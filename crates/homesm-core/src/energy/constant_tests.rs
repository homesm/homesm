//! Constant power and the day rollup (energy/constant.rs, energy/days.rs):
//! a constant estimate set, changed or taken away, and a load helper added,
//! given new watts or removed, mark the home's days to be made again from
//! the day the device was added, from which its constant power counts;
//! an ordinary estimate still marks every day.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, now_ms};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use rusqlite::OptionalExtension;
use serde_json::{Value as Json, json};

use crate::api::tests::{Answer, As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            caps.iter().map(|c| PartCapability::new(c)).collect(),
        )],
    )
    .kind(kind)
    .model("Test")
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), None, method, path, body, &[]).await
}

/// The home's mark: the first day to be made again, if any.
async fn mark(c: &Arc<Core>) -> Option<i64> {
    c.db.call(|dbs| {
        dbs.stats
            .query_row(super::super::days::MARK_SQL, ["p_home"], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

async fn unmark(c: &Arc<Core>) {
    c.db.call(|dbs| {
        dbs.stats
            .execute(super::super::days::UNMARK_SQL, ["p_home"])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// A device as added `days` ago: the day its constant power counts from.
fn added_ago(c: &Core, id: &str, days: i64) -> i64 {
    let mut m = lock(&c.model);
    let at = now_ms() - days * DAY;
    m.devices.get_mut(id).unwrap().added = at;
    m.tz_of("p_home").local_day(at)
}

#[tokio::test]
async fn a_constant_estimate_set_changed_or_taken_away_makes_its_days_again_from_its_device_s_first() {
    let h = home().await;
    let c = &h.core;
    let s = session(c, &person(c, "amy", Rights::administrator()).await);
    c.module_devices(
        MODULE,
        vec![
            device("router", "router", &["onoff"]),
            device("lamp", "light", &["onoff"]),
        ],
        true,
    );
    let (router, lamp) = (id_of(c, "router"), id_of(c, "lamp"));
    let day = added_ago(c, &router, 10);
    let estimate = async |e: Json| {
        let r = req(
            c,
            &s,
            "PATCH",
            &format!("/devices/{router}"),
            Some(json!({ "parts": { "main": { "estimate": e } } })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    };
    assert_eq!(mark(c).await, None);
    estimate(json!({ "watts": 12, "constant": true })).await;
    assert_eq!(mark(c).await, Some(day), "set: from the day the router was added");
    unmark(c).await;
    estimate(json!({ "watts": 14, "constant": true })).await;
    assert_eq!(mark(c).await, Some(day), "changed");
    unmark(c).await;
    // Its name changed: nothing counts otherwise.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/devices/{router}"),
        Some(json!({ "name": "Router" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(mark(c).await, None);
    estimate(Json::Null).await;
    assert_eq!(mark(c).await, Some(day), "taken away");
    unmark(c).await;
    // An ordinary estimate still makes every day again.
    let r = req(
        c,
        &s,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 8 } } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(mark(c).await, Some(i64::MIN));
    unmark(c).await;
    // Removed with a constant estimate: from its first day too.
    estimate(json!({ "watts": 12, "constant": true })).await;
    unmark(c).await;
    c.forget_device(&router);
    let mut tries = 0;
    while mark(c).await.is_none() && tries < 50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        tries += 1;
    }
    assert_eq!(mark(c).await, Some(day), "removed");
}

#[tokio::test]
async fn a_load_helper_added_given_new_watts_or_removed_makes_its_days_again() {
    let h = home().await;
    let c = &h.core;
    let s = session(c, &person(c, "amy", Rights::administrator()).await);
    let r = req(
        c,
        &s,
        "POST",
        "/devices/helpers",
        Some(json!({ "name": "Fridge", "type": "load", "watts": 40 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let fridge = r.json["id"].as_str().unwrap().to_owned();
    let today = lock(&c.model).tz_of("p_home").local_day(now_ms());
    assert_eq!(mark(c).await, Some(today), "added: from today, when it was added");
    unmark(c).await;
    let day = added_ago(c, &fridge, 20);
    let watts = async |w: Json| {
        let r = req(
            c,
            &s,
            "PATCH",
            &format!("/devices/{fridge}/helper"),
            Some(json!({ "watts": w })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    };
    watts(json!(40)).await;
    assert_eq!(mark(c).await, None, "the same watts: nothing counts otherwise");
    watts(json!(55)).await;
    assert_eq!(mark(c).await, Some(day), "new watts: from the day it was added");
    unmark(c).await;
    let r = req(c, &s, "DELETE", &format!("/devices/{fridge}"), None).await;
    assert!(r.status.is_success(), "{}", r.json);
    let mut tries = 0;
    while mark(c).await.is_none() && tries < 50 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        tries += 1;
    }
    assert_eq!(mark(c).await, Some(day), "removed");
}
