//! A rule replayed against history files of a core of its own: when it
//! would have run, which condition held, what it would have sent, and what
//! history could not tell; nothing is sent.

use std::path::PathBuf;

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use homesm_base::time::MINUTE;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::*;
use crate::core::{Config, TokenRec};
use crate::model::{Person, Place, Rights, ValueNames};

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    amy: String,
    bo: String,
    switch: String,
    level: String,
    spare: String,
    lamp: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn token(core: &Arc<Core>, person: &str, name: &str, rights: Rights) -> String {
    lock(&core.model).people.insert(
        person.into(),
        Person {
            id: person.into(),
            name: name.into(),
            user: Some(person.into()),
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
            person: person.into(),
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

async fn helper(core: &Arc<Core>, name: &str, settings: crate::helpers::Settings) -> String {
    crate::helpers::add(core, "p_home", name, Some("p_hall".into()), settings)
        .await
        .unwrap()
}

async fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-replay-{}", homesm_base::ids::random(8)));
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
        m.meta.setup_done = true;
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
    }
    core.db
        .call(|dbs| {
            dbs.home
                .execute_batch(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'Home', 'home', NULL, 0), ('p_hall', 'Hall', 'room', 'p_home', 0);",
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let amy = token(&core, "u_amy", "Amy", Rights::administrator());
    let bo = token(
        &core,
        "u_bo",
        "Bo",
        Rights {
            home: Right::Control,
            ..Default::default()
        },
    );
    let toggle = || crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let number = || crate::helpers::Settings {
        kind: "number".into(),
        min: Some(0.0),
        max: Some(100.0),
        ..Default::default()
    };
    let switch = helper(&core, "Guest switch", toggle()).await;
    let level = helper(&core, "Light level", number()).await;
    let spare = helper(&core, "Spare", number()).await;
    let lamp = helper(&core, "Lamp", toggle()).await;
    Home {
        core,
        dir,
        amy,
        bo,
        switch,
        level,
        spare,
        lamp,
    }
}

fn vid(core: &Core, device: &str, capability: &str, value: &str) -> i64 {
    let key: ValueNames = (device.into(), "main".into(), capability.into(), value.into());
    lock(&core.model).value_ids[&key]
}

/// Writes readings into the week's history file, as the core's flush does.
async fn history(core: &Arc<Core>, states: Vec<(i64, i64, i64)>, samples: Vec<(i64, i64, f64)>) {
    core.db
        .call(move |dbs| {
            for (v, t, s) in states {
                dbs.history(t)?
                    .execute(
                        &format!(
                            "INSERT INTO state_change (b, value_id, t, state) VALUES (?2 / {}, ?1, ?2, ?3)",
                            crate::db::SAMPLE_BUCKET
                        ),
                        params![v, t, s],
                    )
                    .map_err(|e| e.to_string())?;
            }
            for (v, t, x) in samples {
                dbs.history(t)?
                    .execute(
                        &format!(
                            "INSERT INTO sample (b, value_id, t, v) VALUES (?2 / {}, ?1, ?2, ?3)",
                            crate::db::SAMPLE_BUCKET
                        ),
                        params![v, t, x],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn post(core: &Arc<Core>, token: &str, body: Json) -> (StatusCode, Json) {
    let app = crate::api::routes().with_state(core.clone());
    let req = HttpRequest::builder()
        .method("POST")
        .uri("/automation/replay")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(HttpBody::from(body.to_string()))
        .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

fn value(device: &str, capability: &str, value: &str) -> Json {
    json!({ "value": { "device": device, "part": "main", "capability": capability, "value": value } })
}

fn draft(h: &Home) -> Json {
    json!({
        "format": 1, "type": "rule", "id": "guest_light", "name": "Guest light", "enabled": false,
        "mode": { "kind": "restart" },
        "when": [{ "id": "on", "kind": "value_changes",
            "value": { "device": h.switch, "part": "main", "capability": "onoff", "value": "on" }, "to": { "bool": true } }],
        "if": { "op": "or", "args": [
            { "op": "lt", "args": [value(&h.level, "number", "value"), { "number": 30 }] },
            { "op": "eq", "args": [value(&h.spare, "number", "value"), { "number": 5 }] },
        ] },
        "then": [
            { "id": "lamp_on", "do": "command", "target": { "device": h.lamp, "part": "main" }, "capability": "onoff", "command": "turn_on" },
            { "id": "a_while", "do": "delay", "for": { "duration": "PT5M" } },
            { "id": "lamp_off", "do": "command", "target": { "device": h.lamp, "part": "main" }, "capability": "onoff", "command": "turn_off" },
        ],
    })
}

#[tokio::test]
async fn a_draft_replayed_over_recorded_history() {
    let h = home().await;
    let t0 = now_ms() - 3 * HOUR;
    let sw = vid(&h.core, &h.switch, "onoff", "on");
    let lv = vid(&h.core, &h.level, "number", "value");
    history(
        &h.core,
        vec![
            (sw, t0 - 5 * MINUTE, 0),
            (sw, t0 + 10 * MINUTE, 1),
            (sw, t0 + 30 * MINUTE, 0),
            (sw, t0 + 60 * MINUTE, 1),
        ],
        vec![(lv, t0, 12.0), (lv, t0 + 50 * MINUTE, 80.0)],
    )
    .await;
    let lamp_before = lock(&h.core.model)
        .values
        .get(&(h.lamp.clone(), "main".into(), "onoff".into(), "on".into()))
        .map(|v| v.data.clone());
    let (s, r) = post(
        &h.core,
        &h.amy,
        json!({ "document": draft(&h), "from": format_rfc3339(t0), "to": format_rfc3339(t0 + 90 * MINUTE) }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["complete"], json!(true));
    assert_eq!(r["until"], json!(format_rfc3339(t0 + 90 * MINUTE)));
    let runs = r["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{r:#}");
    // At 10 minutes: the level was low, so the lamp would have been on for five minutes.
    let first = &runs[0];
    assert_eq!(first["replay"], json!(true));
    assert_eq!(first["started"], json!(format_rfc3339(t0 + 10 * MINUTE)));
    assert_eq!(first["result"], json!("finished"));
    assert_eq!(first["condition"]["result"], json!(true));
    let steps = first["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["result"], json!("dry"));
    assert!(
        steps[0]["note"]
            .as_str()
            .unwrap()
            .starts_with("would send onoff.turn_on(")
    );
    assert_eq!(steps[2]["started"], json!(format_rfc3339(t0 + 15 * MINUTE)));
    // At 60 minutes the level was 80, and Spare has no reading: no run.
    let second = &runs[1];
    assert_eq!(second["started"], json!(format_rfc3339(t0 + 60 * MINUTE)));
    assert!(second["steps"].as_array().unwrap().is_empty());
    assert_ne!(second["condition"]["result"], json!(true));
    assert_eq!(r["read"]["changes"], json!(4));
    assert_eq!(
        r["history"]["not_recorded"],
        json!([{ "device": h.spare, "part": "main", "capability": "number", "value": "value" }])
    );
    assert_eq!(r["history"]["cannot_tell"], json!(["effects"]));
    assert!(r["history"]["kept_from"].as_str().is_some());
    // Nothing was sent, and the rule was not stored.
    assert_eq!(lock(&h.core.ops).iter().count(), 0);
    let lamp_after = lock(&h.core.model)
        .values
        .get(&(h.lamp.clone(), "main".into(), "onoff".into(), "on".into()))
        .map(|v| v.data.clone());
    assert_eq!(lamp_before, lamp_after);
    assert!(crate::automation::entry_of(&h.core, "p_home", "rule", "guest_light").is_none());
}

#[tokio::test]
async fn what_a_replay_refuses() {
    let h = home().await;
    let now = now_ms();
    let period = |from: i64, to: i64| (format_rfc3339(from), format_rfc3339(to));
    let (f, t) = period(now - HOUR, now);
    let (s, _) = post(
        &h.core,
        &h.bo,
        json!({ "document": draft(&h), "from": f, "to": t }),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "it needs the right to change automations"
    );
    let (f, t) = period(now - 32 * DAY, now);
    let (s, e) = post(
        &h.core,
        &h.amy,
        json!({ "document": draft(&h), "from": f, "to": t }),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["error"]["field"], json!("/from"));
    let (f, t) = period(now, now - HOUR);
    let (s, _) = post(
        &h.core,
        &h.amy,
        json!({ "document": draft(&h), "from": f, "to": t }),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let mut bad = draft(&h);
    bad["then"][0]["target"]["device"] = json!("d_gone");
    let (f, t) = period(now - HOUR, now);
    let (s, e) = post(&h.core, &h.amy, json!({ "document": bad, "from": f, "to": t })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(e["problems"].as_array().is_some_and(|p| !p.is_empty()), "{e}");
    let (s, _) = post(
        &h.core,
        &h.amy,
        json!({ "rule": "not_saved", "from": f, "to": t }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // One at a time in a home.
    let busy = Busy::take(&h.core.cfg.data_dir).unwrap();
    let (s, e) = post(
        &h.core,
        &h.amy,
        json!({ "document": draft(&h), "from": f, "to": t }),
    )
    .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(e["error"]["code"], json!("limit_reached"));
    drop(busy);
    let (s, r) = post(
        &h.core,
        &h.amy,
        json!({ "document": draft(&h), "from": f, "to": t }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    // No history files at all.
    assert!(r["runs"].as_array().unwrap().is_empty());
    assert_eq!(r["history"]["kept_from"], Json::Null);
}

#[tokio::test]
async fn before_readings_begin_hourly_means_stand_in() {
    let h = home().await;
    let lv = vid(&h.core, &h.level, "number", "value");
    let t0 = now_ms() - 3 * HOUR;
    // The week's file exists; the week before it only has statistics.
    history(&h.core, vec![], vec![(lv, t0, 50.0)]).await;
    let kept = week_files(&h.core.cfg.data_dir).first().map(|f| f.0).unwrap();
    h.core
        .db
        .call(move |dbs| {
            for k in 1..=3 {
                dbs.stats
                    .execute(
                        &format!(
                            "INSERT INTO stat_hour (d, value_id, start, mean, min, max) VALUES (?2 / {}, ?1, ?2, 10, 5, 15)",
                            crate::db::HOUR_BUCKET
                        ),
                        params![lv, kept - k * HOUR],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let rule = json!({
        "format": 1, "type": "rule", "id": "late", "name": "Late", "enabled": true,
        "when": [{ "id": "at", "kind": "time", "at": "22:00" }],
        "if": { "op": "lt", "args": [value(&h.level, "number", "value"), { "number": 30 }] },
        "then": [{ "id": "lamp_on", "do": "command", "target": { "device": h.lamp, "part": "main" }, "capability": "onoff", "command": "turn_on" }],
    });
    let (s, r) = post(
        &h.core,
        &h.amy,
        json!({ "document": rule, "from": format_rfc3339(kept - 3 * HOUR), "to": format_rfc3339(kept - MINUTE) }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let runs = r["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{r:#}");
    assert_eq!(runs[0]["started"], json!(format_rfc3339(kept - 2 * HOUR)));
    assert_eq!(runs[0]["condition"]["result"], json!(true));
    assert_eq!(r["history"]["kept_from"], json!(format_rfc3339(kept)));
    assert_eq!(
        r["history"]["statistics_only"],
        json!([{ "device": h.level, "part": "main", "capability": "number", "value": "value", "until": format_rfc3339(kept - MINUTE) }])
    );
}
