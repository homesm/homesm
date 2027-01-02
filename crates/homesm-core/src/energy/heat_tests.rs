//! Heat (energy/heat.rs, docs/contracts/api.md, "Heat"): a heat pump with
//! its own heat and electricity parts gives a COP of 3.2 for a day of 32 kWh
//! from 10 kWh; a heat meter of its own paired by `made_by`, which only a
//! heat part takes; a day with no electricity counted has no COP; heat in no
//! figure of electricity; district heating priced per kWh with its standing
//! charge.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::parse_rfc3339;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, PartCapability, Reading};
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn num(v: &Json) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn device(id: &str, kind: &str, parts: &[(&str, &str)]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts
            .iter()
            .map(|(p, c)| proto::Part::new(*p, vec![PartCapability::new(c)]))
            .collect(),
    )
    .kind(kind)
    .model("Test")
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// A total read at `t` and an hour later, `wh` more: the Wh counted in that
/// hour.
fn an_hour(id: &str, part: &str, cap: &str, from: f64, wh: f64, t: &str) -> Vec<Reading> {
    let r = |x: f64, t: i64| {
        Reading::new(id, part, cap, cap_value(cap), Data::Number(x))
            .at(t)
            .quality(Quality::Fresh)
    };
    vec![r(from, at(t)), r(from + wh, at(t) + 3_600_000)]
}

fn cap_value(cap: &str) -> &'static str {
    match cap {
        "heat_meter" => "energy",
        _ => "imported",
    }
}

async fn energy(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.json);
    r.json
}

/// A part `main`'s energy settings set with `PATCH /devices/{id}`.
async fn set(c: &Arc<Core>, sa: &str, d: &str, energy: Json) -> crate::api::tests::Answer {
    let body = json!({ "parts": { "main": { "energy": energy } } });
    call(
        c,
        As::Cookie(sa),
        None,
        "PATCH",
        &format!("/devices/{d}"),
        Some(body),
        &[],
    )
    .await
}

fn day(from: &str, to: &str) -> String {
    format!("from={from}&to={to}")
}

/// A heat pump with its heat part and its electricity part: 32 kWh of heat
/// from 10 kWh on the 15th is 3.2; on the 16th 28 kWh with no electricity
/// counted has no COP; the period's COP is that of the days with both. Heat
/// is in no figure of electricity.
#[tokio::test]
async fn a_heat_pump_with_both_parts_gives_its_cop_by_day() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "hp",
            "heat_pump",
            &[("heat", "heat_meter"), ("power", "energy_meter")],
        )],
        true,
    );
    let mut readings = an_hour(
        "hp",
        "heat",
        "heat_meter",
        1_000_000.0,
        32_000.0,
        "2026-06-15T09:30:00Z",
    );
    readings.extend(an_hour(
        "hp",
        "power",
        "energy_meter",
        500_000.0,
        10_000.0,
        "2026-06-15T09:30:00Z",
    ));
    readings.extend(an_hour(
        "hp",
        "heat",
        "heat_meter",
        1_032_000.0,
        28_000.0,
        "2026-06-16T09:30:00Z",
    ));
    c.module_readings(MODULE, readings);
    c.flush(true).await;
    let a = energy(c, &sa, &day("2026-06-14T23:00:00Z", "2026-06-16T23:00:00Z")).await;
    let x = &a["media"]["heat"];
    assert!(close(num(&x["wh"]), 60_000.0), "{a}");
    assert!(close(num(&x["days"][0]["wh"]), 32_000.0), "{a}");
    assert!(close(num(&x["days"][0]["electricity_wh"]), 10_000.0), "{a}");
    assert!(close(num(&x["days"][0]["cop"]), 3.2), "{a}");
    assert!(x["days"][1].get("cop").is_none(), "no electricity counted: {a}");
    assert!(close(num(&x["cop"]), 3.2), "{a}");
    assert!(close(num(&x["cop_wh"]), 32_000.0), "{a}");
    assert!(close(num(&x["cop_electricity_wh"]), 10_000.0), "{a}");
    assert!(close(num(&x["electricity_wh"]), 10_000.0), "{a}");
    assert!(close(num(&x["parts"][0]["wh"]), 60_000.0), "{a}");
    assert!(
        x["hours"].is_null()
            || x["hours"]
                .as_array()
                .is_some_and(|h| h.iter().all(|s| s.get("cop").is_none())),
        "{a}"
    );
    // Heat is never electricity.
    assert!(close(num(&a["measured_wh"]), 10_000.0), "{a}");
    assert!(a["home"]["wh"].as_f64().is_none_or(|w| close(w, 10_000.0)), "{a}");
}

/// A heat meter of its own, paired by `made_by` with the electricity meter
/// of the heat pump; `made_by` only on a heat part, shown in the roles.
#[tokio::test]
async fn a_heat_meter_is_paired_by_made_by() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("hm", "heat_meter", &[("main", "heat_meter")]),
            device("em", "energy_meter", &[("main", "energy_meter")]),
        ],
        true,
    );
    let (hm, em) = (id_of(c, "hm"), id_of(c, "em"));
    let r = set(
        c,
        &sa,
        &em,
        json!({ "made_by": { "device": hm, "part": "main" } }),
    )
    .await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy/made_by",
        "{}",
        r.json
    );
    let r = set(
        c,
        &sa,
        &hm,
        json!({ "made_by": { "device": hm, "part": "main" } }),
    )
    .await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy/made_by",
        "a heat part: {}",
        r.json
    );
    let r = set(
        c,
        &sa,
        &hm,
        json!({ "made_by": { "device": em, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let roles = call(c, As::Cookie(&sa), None, "GET", "/energy/roles", None, &[])
        .await
        .json;
    let entry = roles["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["device"] == hm.as_str())
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        entry["made_by"],
        json!({ "device": em, "part": "main" }),
        "{roles}"
    );
    let mut readings = an_hour("hm", "main", "heat_meter", 0.0, 30_000.0, "2026-06-15T09:30:00Z");
    readings.extend(an_hour(
        "em",
        "main",
        "energy_meter",
        0.0,
        10_000.0,
        "2026-06-15T09:30:00Z",
    ));
    c.module_readings(MODULE, readings);
    c.flush(true).await;
    let a = energy(c, &sa, &day("2026-06-14T23:00:00Z", "2026-06-15T23:00:00Z")).await;
    assert!(close(num(&a["media"]["heat"]["cop"]), 3.0), "{a}");
    // Taken away.
    let r = set(c, &sa, &hm, json!({ "made_by": null })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = energy(c, &sa, &day("2026-06-14T23:00:00Z", "2026-06-15T23:00:00Z")).await;
    assert!(a["media"]["heat"].get("cop").is_none(), "{a}");
}

/// District heating at 0.12 per kWh with 15 a month: a November day of 64
/// kWh costs 7.68 with 0.5 of standing charge, both in the net total.
#[tokio::test]
async fn district_heating_is_priced_per_kwh_with_its_standing_charge() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("hm", "heat_meter", &[("main", "heat_meter")])],
        true,
    );
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": { "heat": { "tariffs": [{
            "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.12 },
            "standing_charge": { "amount": 15, "per": "month" },
        }] } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    c.module_readings(
        MODULE,
        an_hour("hm", "main", "heat_meter", 0.0, 64_000.0, "2026-11-27T09:30:00Z"),
    );
    c.flush(true).await;
    let a = energy(c, &sa, &day("2026-11-27T00:00:00Z", "2026-11-28T00:00:00Z")).await;
    let x = &a["media"]["heat"];
    assert!(close(num(&x["wh"]), 64_000.0), "{a}");
    assert!(close(num(&x["cost"]), 7.68), "{a}");
    assert!(close(num(&x["fixed_cost"]), 0.5), "{a}");
    assert!(close(num(&x["days"][0]["cost"]), 7.68), "{a}");
    assert!(close(num(&a["cost"]), 8.18), "the net total: {a}");
    assert!(x.get("cop").is_none() && x.get("electricity_wh").is_none(), "{a}");
    assert!(close(num(&a["measured_wh"]), 0.0), "{a}");
}

/// (Review A.6) A heat pump's heat is its top-level heat parts: a heat meter
/// inside the pump's own heat part, paired with the same electricity,
/// counts once; a person who may not see that inner part gets no COP.
#[tokio::test]
async fn a_heat_pump_counts_its_top_level_heat_and_all_its_parts_seen() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device(
                "hp",
                "heat_pump",
                &[("heat", "heat_meter"), ("power", "energy_meter")],
            ),
            device("hs", "heat_meter", &[("main", "heat_meter")]),
        ],
        true,
    );
    let (hp, hs) = (id_of(c, "hp"), id_of(c, "hs"));
    let r = set(
        c,
        &sa,
        &hs,
        json!({ "parent": { "device": hp, "part": "heat" }, "made_by": { "device": hp, "part": "power" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut readings = an_hour("hp", "heat", "heat_meter", 0.0, 32_000.0, "2026-06-15T09:30:00Z");
    readings.extend(an_hour(
        "hs",
        "main",
        "heat_meter",
        0.0,
        10_000.0,
        "2026-06-15T09:30:00Z",
    ));
    readings.extend(an_hour(
        "hp",
        "power",
        "energy_meter",
        0.0,
        10_000.0,
        "2026-06-15T09:30:00Z",
    ));
    c.module_readings(MODULE, readings);
    c.flush(true).await;
    let q = day("2026-06-14T23:00:00Z", "2026-06-15T23:00:00Z");
    let a = energy(c, &sa, &q).await;
    assert!(close(num(&a["media"]["heat"]["cop"]), 3.2), "{a}");
    let bo = person(
        c,
        "bo",
        Rights {
            devices: [(hp.clone(), crate::model::Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let b = energy(c, &sb, &q).await;
    assert!(b["media"]["heat"].get("cop").is_none(), "{b}");
}

/// (Review A.13) A pairing that names the new electricity meter covers the
/// days before its swap through the meter it replaced.
#[tokio::test]
async fn cop_follows_the_electricity_back_through_its_swap() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("hm", "heat_meter", &[("main", "heat_meter")]),
            device("e1", "energy_meter", &[("main", "energy_meter")]),
            device("e2", "energy_meter", &[("main", "energy_meter")]),
        ],
        true,
    );
    let [hm, e1, e2] = ["hm", "e1", "e2"].map(|d| id_of(c, d));
    let mut readings = an_hour("hm", "main", "heat_meter", 0.0, 32_000.0, "2026-06-15T09:30:00Z");
    readings.extend(an_hour(
        "e1",
        "main",
        "energy_meter",
        0.0,
        10_000.0,
        "2026-06-15T09:30:00Z",
    ));
    readings.extend(an_hour(
        "hm",
        "main",
        "heat_meter",
        32_000.0,
        30_000.0,
        "2026-06-16T09:30:00Z",
    ));
    readings.extend(an_hour(
        "e2",
        "main",
        "energy_meter",
        0.0,
        10_000.0,
        "2026-06-16T09:30:00Z",
    ));
    c.module_readings(MODULE, readings);
    c.flush(true).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/energy/roles/replace",
        Some(json!({ "from": { "device": e1, "part": "main" }, "to": { "device": e2, "part": "main" }, "at": "2026-06-15T23:00:00Z" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = set(
        c,
        &sa,
        &hm,
        json!({ "made_by": { "device": e2, "part": "main" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = energy(c, &sa, &day("2026-06-14T23:00:00Z", "2026-06-16T23:00:00Z")).await;
    let x = &a["media"]["heat"];
    assert!(
        close(num(&x["days"][0]["cop"]), 3.2),
        "the day before the swap: {a}"
    );
    assert!(close(num(&x["days"][1]["cop"]), 3.0), "{a}");
}
