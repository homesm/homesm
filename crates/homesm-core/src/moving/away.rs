//! Removing a home that moved to another installation (docs/contracts/
//! api.md, "Moving a home out"): its check, and its run as one operation,
//! which does what a flat's move-out does (building/moves.rs) to the whole
//! home and then removes it.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use homesm_protocol::method;
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, St, accepted, ok};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Right};

fn need(core: &Core, p: &Principal, home: &str) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    p.need_installation(Right::Administer)?;
    let m = lock(&core.model);
    if !m.is_home(home) {
        return Err(ApiError::not_found("home"));
    }
    if home == FIRST_HOME {
        return Err(ApiError::conflict(
            "the first home is the installation's: it moves with the whole installation, by a backup",
        ));
    }
    if m.building.on && m.building.occupied(home) {
        return Err(crate::building::not_vacant());
    }
    Ok(())
}

/// A device that leaves its network, rather than only going.
fn on_a_network(d: &crate::model::DeviceRec) -> bool {
    !super::own_module(&d.module) && d.module != crate::homes::MODULE && d.waiting.is_none()
}

async fn check_json(core: &Arc<Core>, home: &str) -> Result<Json, ApiError> {
    let documents = crate::automation::count(core, Some(home));
    let tokens = lock(&core.tokens)
        .values()
        .filter(|t| t.home.as_deref() == Some(home))
        .count();
    let mut v = {
        let m = lock(&core.model);
        let mut lists = 0;
        let mut history = 0;
        let devices: Vec<Json> = m
            .devices
            .values()
            .filter(|d| d.home == home)
            .map(|d| {
                if d.module == crate::lists::MODULE {
                    lists += 1;
                }
                history += m.value_ids.keys().filter(|k| k.0 == d.id).count();
                if on_a_network(d) {
                    json!({ "id": d.id, "name": d.name, "fate": "removed", "module_running": core.host.is_running(&d.module) })
                } else {
                    json!({ "id": d.id, "name": d.name, "fate": "deleted" })
                }
            })
            .collect();
        let people = m.presence.home(home).map_or(0, |h| h.settings.len());
        json!({
            "home": home, "name": m.home_name(home), "devices": devices, "documents": documents,
            "screens": 0, "lists": lists, "history": history, "tokens": tokens, "people": people,
        })
    };
    let h = home.to_owned();
    let (screens, chat) = core
        .db
        .call(move |dbs| {
            let screens = dbs
                .home
                .query_row("SELECT count(*) FROM screen WHERE home = ?1", params![h], |r| {
                    r.get::<_, i64>(0)
                })
                .map_err(|e| e.to_string())?;
            Ok((screens, dbs.chat_exists(&h)))
        })
        .await?;
    v["screens"] = json!(screens);
    v["chat"] = json!(chat);
    Ok(v)
}

/// Whether a home keeps a chat file: chat does not move (A13).
async fn keeps_chat(core: &Arc<Core>, home: &str) -> Result<bool, ApiError> {
    let (h, c2) = (home.to_owned(), core.clone());
    Ok(core
        .db
        .call(move |dbs| crate::chat::settings::keeps_file(&c2, dbs, &h))
        .await?)
}

pub async fn check(State(core): St, Auth(p): Auth, Path(home): Path<String>) -> R {
    need(&core, &p, &home)?;
    ok(check_json(&core, &home).await?)
}

pub async fn run(State(core): St, Auth(p): Auth, Path(home): Path<String>) -> R {
    need(&core, &p, &home)?;
    // Chat does not move: the run waits until the home's chat is erased,
    // which tells every member and leaves them 7 days to save theirs.
    if keeps_chat(&core, &home).await? {
        return Err(ApiError::conflict(
            "this home keeps chat: erase its chat first (POST /chat/erase), which leaves its members 7 days to save theirs",
        ));
    }
    if !lock(&core.model).building.moving.insert(home.clone()) {
        return Err(ApiError::conflict("this home is being moved away"));
    }
    let mut op = crate::ops::Op::new("move_away", p.cause(), Some(p.person.clone()));
    op.progress = Some(0.0);
    let id = op.id.clone();
    let j = op.json();
    lock(&core.ops).insert(op);
    let (core2, by) = (core.clone(), p.person.clone());
    tokio::spawn(async move {
        let r = away(&core2, &home, &by).await;
        lock(&core2.model).building.moving.remove(&home);
        match r {
            Ok((done, failed)) => crate::commands::finish(
                &core2,
                &id,
                "done",
                Some(done),
                (!failed.is_empty()).then(|| failed.join(" ")),
            ),
            Err(e) => crate::commands::finish(&core2, &id, "failed", None, Some(e.message)),
        }
        core2.access_changed();
        core2.bus.send(crate::events::Topic::System, Json::Null);
    });
    accepted(j)
}

/// The run: what it did, and what it could not do.
async fn away(core: &Arc<Core>, home: &str, by: &str) -> Result<(String, Vec<String>), ApiError> {
    let mut failed = Vec::new();
    let (devices, values) = {
        let m = lock(&core.model);
        let devices: Vec<(String, String, String, String, bool)> = m
            .devices
            .values()
            .filter(|d| d.home == home)
            .map(|d| {
                (
                    d.id.clone(),
                    d.name.clone(),
                    d.module.clone(),
                    d.module_device.clone(),
                    on_a_network(d),
                )
            })
            .collect();
        let ids: HashSet<&String> = devices.iter().map(|d| &d.0).collect();
        let values: Vec<i64> = m
            .value_ids
            .iter()
            .filter(|(k, _)| ids.contains(&k.0))
            .map(|(_, v)| *v)
            .collect();
        (devices, values)
    };
    // Its devices leave their networks; the others only go.
    let mut removed = 0;
    for (id, name, module, mdev, network) in &devices {
        if *network {
            if core.host.is_running(module) {
                if let Err(e) = core
                    .host
                    .call(module, method::DEVICE_REMOVE, json!({ "device": mdev }), 5000)
                    .await
                {
                    failed.push(format!(
                        "{name}: its module did not remove it from its network ({}); reset it before it is used elsewhere.",
                        e.message
                    ));
                }
            } else {
                failed.push(format!(
                    "{name}: its module is not running, so it is still on its network; reset it before it is used elsewhere."
                ));
            }
            removed += 1;
        }
        core.forget_device(id);
    }
    // Its documents, with their drafts, runs and traces.
    let gone_docs = crate::automation::clear_home(core, home, &[]).await?;
    // Its history, from every week's file and stats.db, in batches.
    let all: Vec<String> = devices.iter().map(|d| d.0.clone()).collect();
    let (deleted, left) = crate::building::moves::delete_history(core, home, &all, &values).await?;
    failed.extend(left);
    // The presence there, and what was sent of the home.
    let h2 = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute("DELETE FROM person_presence WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM household WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM quiet_hours WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_budget WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_bill WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_fix WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_budget_alert WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_digest WHERE home = ?1", params![h2])
                .map_err(e)?;
            crate::energy::power_down::forget(&dbs.home, &h2)?;
            dbs.home
                .execute("DELETE FROM zones WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM adaptive_lighting WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM room_lighting WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM home_mode WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM hunch_answer WHERE home = ?1", params![h2])
                .map_err(e)?;
            crate::energy::hunt::forget(&dbs.home, &h2)?;
            dbs.home
                .execute(
                    "DELETE FROM notification WHERE json_extract(body, '$.home') = ?1",
                    params![h2],
                )
                .map_err(e)?;
            dbs.state
                .execute("DELETE FROM presence_state WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.state
                .execute("DELETE FROM household_state WHERE home = ?1", params![h2])
                .map_err(e)?;
            crate::presence::modes::remove_home(dbs, &h2)?;
            Ok(())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.presence.homes.remove(home);
        m.quiet.remove(home);
        m.whereabouts.remove_home(home);
        m.adaptive.remove(home);
        m.room_lighting.remove_home(home);
        m.hunches.remove(home);
        m.hunt.remove(home);
        m.power_down.remove(home);
    }
    lock(&core.notifications).retain(|n| n.body.get("home").and_then(Json::as_str) != Some(home));
    let name = lock(&core.model).home_name(home);
    crate::installation::remove_empty(core, by, home, crate::chat::gone::Kept::Taken).await?;
    core.recheck_automation();
    let done = format!(
        "{name} was removed. Devices removed from their networks: {removed}; gone with it: {}; rules, routines and scenes gone: {gone_docs}; rows of history deleted: {deleted}.",
        devices.len() - removed
    );
    Ok((done, failed))
}
