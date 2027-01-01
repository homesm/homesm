//! Gas and water (energy/media.rs, docs/contracts/api.md, "Gas and water"):
//! a meter's m³ as litres; gas's energy from the meter's own kWh, and
//! through the calorific value of the tariff in force each day, one that
//! changes mid-month; `cost_missing` with only a volume and no calorific
//! value; no gas in a home without a gas part; a hot water meter inside the
//! home's water meter counted once, with its rest, and as the person sees
//! it; each medium's standing charge per day, in the net total only.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{format_rfc3339, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn num(v: &Json) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

/// A meter of gas or water with one part `main` and these optional values.
fn meter(id: &str, medium: Medium, values: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![PartCapability::new(medium.capability()).with_values(values)],
        )],
    )
    .kind(medium.capability())
    .model("Test")
}

fn plug(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![PartCapability::new("energy_meter")],
        )],
    )
    .kind("plug")
    .model("Test")
}

fn reading(id: &str, cap: &str, value: &str, x: f64, t: &str) -> Reading {
    Reading::new(id, "main", cap, value, Data::Number(x))
        .at(at(t))
        .quality(Quality::Fresh)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

async fn get(c: &Arc<Core>, sa: &str, from: &str, to: &str) -> Json {
    let path = format!("/energy?from={from}&to={to}");
    let r = call(c, As::Cookie(sa), None, "GET", &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
    r.json
}

const DAY_FROM: &str = "2026-06-15T00:00:00Z";
const DAY_TO: &str = "2026-06-16T00:00:00Z";

/// A module turns a meter's m³ into litres by the catalogue's units, as it
/// sends them: 1,000 m³ then 1,004.2 m³ are 4,200 L of gas in the answer.
/// A meter that counts only volume has no energy without a calorific value:
/// its hours with gas are counted, and the home has no water.
#[tokio::test]
async fn a_meters_cubic_metres_are_litres_in_the_answer() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("gas", Medium::Gas, &[])], true);
    let gas = id_of(c, "gas");
    let m3 = |x: f64| {
        Catalogue::get()
            .units
            .to_stored(x, "cubic_metre")
            .unwrap_or(f64::NAN)
    };
    c.module_readings(
        MODULE,
        vec![
            reading("gas", "gas_meter", "volume", m3(1000.0), "2026-06-15T09:30:00Z"),
            reading("gas", "gas_meter", "volume", m3(1004.2), "2026-06-15T10:30:00Z"),
        ],
    );
    c.flush(true).await;
    let a = get(c, &sa, DAY_FROM, DAY_TO).await;
    let g = &a["media"]["gas"];
    assert!(close(num(&g["volume_l"]), 4200.0), "{a}");
    assert_eq!(g["parts"][0]["device"], gas.as_str(), "{a}");
    assert!(close(num(&g["parts"][0]["volume_l"]), 4200.0), "{a}");
    assert!(close(num(&g["days"][0]["volume_l"]), 4200.0), "{a}");
    assert_eq!(g["wh_source"], "none", "{a}");
    assert!(g.get("wh").is_none() && g.get("co2_g").is_none(), "{a}");
    assert!(g["days"][0].get("wh").is_none(), "{a}");
    assert_eq!(
        g["hours_without_wh"], 1,
        "the step's hour, of its reading at 10:30: {a}"
    );
    assert!(
        g["hours"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|x| x.get("wh").is_none()),
        "no hour has an energy when the period has none: {a}"
    );
    assert!(g.get("cost").is_none(), "no gas tariff, no cost: {a}");
    assert!(a["media"].get("water").is_none(), "{a}");
    assert!(
        close(num(&a["measured_wh"]), 0.0),
        "gas is never electricity: {a}"
    );
}

/// A gas meter that counts kWh as well gives the gas's energy itself: 1,000
/// L with 11 kWh, and the CO₂ of 11 kWh of natural gas.
#[tokio::test]
async fn gas_energy_is_the_meters_own_kwh_where_it_counts_them() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("gas", Medium::Gas, &["energy"])], true);
    c.module_readings(
        MODULE,
        vec![
            reading("gas", "gas_meter", "volume", 1_000_000.0, "2026-06-15T09:30:00Z"),
            reading("gas", "gas_meter", "energy", 5_000_000.0, "2026-06-15T09:30:00Z"),
            reading("gas", "gas_meter", "volume", 1_001_000.0, "2026-06-15T10:30:00Z"),
            reading("gas", "gas_meter", "energy", 5_011_000.0, "2026-06-15T10:30:00Z"),
        ],
    );
    c.flush(true).await;
    let a = get(c, &sa, DAY_FROM, DAY_TO).await;
    let g = &a["media"]["gas"];
    assert!(close(num(&g["volume_l"]), 1000.0), "{a}");
    assert!(close(num(&g["wh"]), 11_000.0), "{a}");
    assert_eq!(g["wh_source"], "meter", "{a}");
    assert!(g.get("hours_without_wh").is_none(), "{a}");
    assert!(close(num(&g["co2_g"]), 2028.62), "11 kWh × 184.42 g: {a}");
    assert!(close(num(&g["parts"][0]["wh"]), 11_000.0), "{a}");
    assert!(close(num(&g["days"][0]["wh"]), 11_000.0), "{a}");
    assert!(close(num(&a["measured_wh"]), 0.0), "{a}");
    assert_eq!(a["parts"], json!([]), "{a}");
}

/// A home with water and no gas part has no `media.gas`, so a UI shows no
/// gas tab; someone who may see neither meter has no `media` at all.
#[tokio::test]
async fn no_gas_in_a_home_without_a_gas_part() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![meter("water", Medium::Water, &[]), plug("plug")],
        true,
    );
    let (water, plug) = (id_of(c, "water"), id_of(c, "plug"));
    c.module_readings(
        MODULE,
        vec![
            reading("water", "water_meter", "volume", 100.0, "2026-06-15T09:30:00Z"),
            reading("water", "water_meter", "volume", 150.0, "2026-06-15T10:30:00Z"),
        ],
    );
    c.flush(true).await;
    let a = get(c, &sa, DAY_FROM, DAY_TO).await;
    assert!(a["media"].get("gas").is_none(), "{a}");
    assert!(close(num(&a["media"]["water"]["volume_l"]), 50.0), "{a}");
    assert_eq!(a["media"]["water"]["parts"][0]["device"], water.as_str(), "{a}");
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(plug, Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let a = get(c, &session(c, &bo), DAY_FROM, DAY_TO).await;
    assert!(a.get("media").is_none(), "{a}");
}

/// The hot water meter below the home's water meter is inside it: the home
/// used 740 L, 480 L of it the rest. Someone who may see the hot water meter
/// alone has it at the top, with no parent; someone who may see the home's
/// meter alone has its 740 L and no rest, the hot water in no figure.
#[tokio::test]
async fn a_hot_water_meter_inside_the_home_water_meter_counts_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            meter("water", Medium::Water, &[]),
            meter("hot", Medium::Water, &[]),
        ],
        true,
    );
    let (water, hot) = (id_of(c, "water"), id_of(c, "hot"));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{hot}"),
        Some(json!({ "parts": { "main": { "energy": { "parent": { "device": water, "part": "main" } } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    c.module_readings(
        MODULE,
        vec![
            reading("water", "water_meter", "volume", 1000.0, "2026-06-15T09:30:00Z"),
            reading("hot", "water_meter", "volume", 500.0, "2026-06-15T09:30:00Z"),
            reading("water", "water_meter", "volume", 1740.0, "2026-06-15T10:30:00Z"),
            reading("hot", "water_meter", "volume", 760.0, "2026-06-15T10:30:00Z"),
        ],
    );
    c.flush(true).await;
    let a = get(c, &sa, DAY_FROM, DAY_TO).await;
    let w = &a["media"]["water"];
    assert!(close(num(&w["volume_l"]), 740.0), "counted once: {a}");
    assert_eq!(
        w["parts"][0]["device"],
        water.as_str(),
        "the most volume first: {a}"
    );
    assert!(close(num(&w["parts"][0]["rest_l"]), 480.0), "{a}");
    assert!(w["parts"][0].get("parent").is_none(), "{a}");
    assert_eq!(w["parts"][1]["device"], hot.as_str(), "{a}");
    assert_eq!(
        w["parts"][1]["parent"],
        json!({ "device": water, "part": "main" }),
        "{a}"
    );
    assert!(close(num(&w["parts"][1]["volume_l"]), 260.0), "{a}");

    let only = |d: &str| Rights {
        home: Right::None,
        devices: [(d.to_owned(), Right::See)].into(),
        ..Rights::default()
    };
    let bo = person(c, "bo", only(&hot)).await;
    let a = get(c, &session(c, &bo), DAY_FROM, DAY_TO).await;
    let w = &a["media"]["water"];
    assert!(close(num(&w["volume_l"]), 260.0), "at the top for them: {a}");
    assert_eq!(w["parts"].as_array().map(Vec::len), Some(1), "{a}");
    assert!(w["parts"][0].get("parent").is_none(), "{a}");
    let cy = person(c, "cy", only(&water)).await;
    let a = get(c, &session(c, &cy), DAY_FROM, DAY_TO).await;
    let w = &a["media"]["water"];
    assert!(close(num(&w["volume_l"]), 740.0), "{a}");
    assert_eq!(w["parts"].as_array().map(Vec::len), Some(1), "{a}");
    assert!(w["parts"][0].get("rest_l").is_none(), "{a}");
}

// ------------------------------------------------------------------ priced by the home's tariffs

/// The home's tariffs set as `PUT /energy/tariffs` takes them, in EUR.
async fn set_tariffs(c: &Arc<Core>, sa: &str, media: Json) {
    let r = call(
        c,
        As::Cookie(sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": media })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// `GET /energy` with this query.
async fn energy(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.json);
    r.json
}

/// A meter's volume read at `t` and an hour later, `litres` more: the
/// litres counted in that hour.
fn an_hour_of(id: &str, cap: &str, from: f64, litres: f64, t: &str) -> Vec<Reading> {
    let t2 = format_rfc3339(at(t) + 3_600_000);
    vec![
        reading(id, cap, "volume", from, t),
        reading(id, cap, "volume", from + litres, &t2),
    ]
}

/// A meter that counts only volume, in November in the home's time zone
/// (UTC+1): the gas tariff of 11.2 kWh/m³ prices the 14th's 1,000 L as
/// 11.2 kWh, the one from the 15th with 11.4 the 15th's as 11.4 kWh, at
/// 0.11 a kWh; one from the 20th without a calorific value takes none from
/// the one before it: the 20th's gas has no energy, so no cost.
#[tokio::test]
async fn gas_kwh_through_the_calorific_value_of_each_days_tariff() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("gas", Medium::Gas, &[])], true);
    set_tariffs(
        c,
        &sa,
        json!({ "gas": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.11 }, "calorific_value": 11.2 },
            { "valid_from": "2026-11-15", "price": { "kind": "fixed", "per_unit": 0.11 }, "calorific_value": 11.4 },
            { "valid_from": "2026-11-20", "price": { "kind": "fixed", "per_unit": 0.11 } },
        ] } }),
    )
    .await;
    for (from, litres, t) in [
        (100_000.0, 1000.0, "2026-11-14T09:30:00Z"),
        (101_000.0, 1000.0, "2026-11-15T09:30:00Z"),
        (102_000.0, 500.0, "2026-11-20T09:30:00Z"),
    ] {
        c.module_readings(MODULE, an_hour_of("gas", "gas_meter", from, litres, t));
    }
    c.flush(true).await;
    let a = energy(c, &sa, "period=month&at=2026-11-14T12:00:00Z").await;
    let g = &a["media"]["gas"];
    assert!(close(num(&g["volume_l"]), 2500.0), "{a}");
    assert!(close(num(&g["wh"]), 22_600.0), "{a}");
    assert_eq!(g["wh_source"], "calorific_value", "{a}");
    assert!(
        close(num(&g["days"][13]["wh"]), 11_200.0),
        "the 14th at 11.2: {a}"
    );
    assert!(
        close(num(&g["days"][14]["wh"]), 11_400.0),
        "the 15th at 11.4: {a}"
    );
    assert!(g["days"][19].get("wh").is_none(), "the 20th has none: {a}");
    assert_eq!(g["hours_without_wh"], 1, "{a}");
    assert_eq!(g["cost_missing"], "calorific_value", "{a}");
    assert!(close(num(&g["cost"]), 2.486), "22.6 kWh at 0.11: {a}");
    assert!(close(num(&g["co2_g"]), 4167.892), "{a}");
    assert!(g.get("fixed_cost").is_none(), "no standing charge: {a}");
    assert!(close(num(&a["cost"]), 2.486), "the net total: {a}");
    assert_eq!(a["currency"], "EUR", "{a}");
    assert!(a.get("energy_cost").is_none(), "no electricity tariff: {a}");
}

/// A gas price and a meter that counts only volume, with no calorific
/// value: no energy, so no energy cost, `cost_missing`; the net total is the
/// gas's standing charge (the contract's example).
#[tokio::test]
async fn only_volume_and_no_calorific_value_is_cost_missing() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("gas", Medium::Gas, &[])], true);
    set_tariffs(
        c,
        &sa,
        json!({ "gas": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.11 }, "standing_charge": { "amount": 0.4, "per": "day" } },
        ] } }),
    )
    .await;
    c.module_readings(
        MODULE,
        an_hour_of("gas", "gas_meter", 5000.0, 3900.0, "2026-11-27T07:30:00Z"),
    );
    c.flush(true).await;
    let a = energy(c, &sa, "period=day&at=2026-11-27T12:00:00Z").await;
    let g = &a["media"]["gas"];
    assert!(close(num(&g["volume_l"]), 3900.0), "{a}");
    assert_eq!(g["wh_source"], "none", "{a}");
    assert!(g.get("wh").is_none() && g.get("co2_g").is_none(), "{a}");
    assert!(close(num(&g["cost"]), 0.0), "{a}");
    assert_eq!(g["cost_missing"], "calorific_value", "{a}");
    assert!(close(num(&g["fixed_cost"]), 0.4), "{a}");
    assert!(g["days"][0].get("wh").is_none(), "{a}");
    assert!(close(num(&g["days"][0]["cost"]), 0.0), "{a}");
    assert!(close(num(&a["cost"]), 0.4), "{a}");
    assert!(
        a.get("energy_cost").is_none() && a.get("fixed_cost").is_none(),
        "{a}"
    );
}

/// A week of 9 to 15 November: electricity's standing charge 0.35 a day;
/// gas at 0.11/kWh, 11.2 kWh/m³ and 0.4 a day; water at 2.1/m³ and 6 a
/// month, the hot water inside the home's meter. Each medium's standing
/// charges are those of the 7 days; the net total adds them and each
/// medium's cost, while the answer's `fixed_cost` stays electricity's.
/// Asked for one device, there are none.
#[tokio::test]
async fn each_mediums_standing_charge_counts_per_day_in_the_net_total() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            meter("gas", Medium::Gas, &[]),
            meter("water", Medium::Water, &[]),
            meter("hot", Medium::Water, &[]),
        ],
        true,
    );
    let (gas, water, hot) = (id_of(c, "gas"), id_of(c, "water"), id_of(c, "hot"));
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{hot}"),
        Some(json!({ "parts": { "main": { "energy": { "parent": { "device": water, "part": "main" } } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    set_tariffs(
        c,
        &sa,
        json!({
            "electricity": { "tariffs": [
                { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.24 }, "standing_charge": { "amount": 0.35, "per": "day" } },
            ] },
            "gas": { "tariffs": [
                { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.11 }, "standing_charge": { "amount": 0.4, "per": "day" }, "calorific_value": 11.2 },
            ] },
            "water": { "tariffs": [
                { "valid_from": null, "price": { "kind": "fixed", "per_unit": 2.1 }, "standing_charge": { "amount": 6, "per": "month" } },
            ] },
        }),
    )
    .await;
    let mut readings = Vec::new();
    let (mut gas_at, mut water_at) = (10_000.0, 10_000.0);
    for (k, (g, w)) in [(4200.0, 310.0), (3800.0, 285.0), (2000.0, 145.0)]
        .into_iter()
        .enumerate()
    {
        let t = format!("2026-11-{:02}T07:30:00Z", 10 + k);
        readings.extend(an_hour_of("gas", "gas_meter", gas_at, g, &t));
        readings.extend(an_hour_of("water", "water_meter", water_at, w, &t));
        (gas_at, water_at) = (gas_at + g, water_at + w);
    }
    readings.extend(an_hour_of(
        "hot",
        "water_meter",
        500.0,
        260.0,
        "2026-11-10T07:30:00Z",
    ));
    readings.sort_by_key(|r| r.at);
    c.module_readings(MODULE, readings);
    c.flush(true).await;
    let q = "period=week&at=2026-11-11T12:00:00Z";
    let a = energy(c, &sa, q).await;
    let (g, wt) = (&a["media"]["gas"], &a["media"]["water"]);
    assert!(close(num(&g["wh"]), 112_000.0), "{a}");
    assert!(close(num(&g["cost"]), 12.32), "{a}");
    assert!(close(num(&g["fixed_cost"]), 2.8), "7 days of 0.4: {a}");
    assert!(close(num(&g["co2_g"]), 20_655.04), "{a}");
    assert!(close(num(&g["days"][1]["cost"]), 5.1744), "the 10th: {a}");
    assert!(close(num(&wt["volume_l"]), 740.0), "{a}");
    assert!(close(num(&wt["cost"]), 1.554), "{a}");
    assert!(
        close(num(&wt["fixed_cost"]), 1.4),
        "7 of November's 30 days of 6: {a}"
    );
    assert_eq!(wt["parts"][0]["device"], water.as_str(), "{a}");
    assert!(close(num(&wt["parts"][0]["rest_l"]), 480.0), "{a}");
    assert!(close(num(&a["fixed_cost"]), 2.45), "electricity's alone: {a}");
    assert!(close(num(&a["energy_cost"]), 0.0), "{a}");
    assert!(
        close(num(&a["cost"]), 2.45 + 12.32 + 2.8 + 1.554 + 1.4),
        "the net total: {a}"
    );
    assert_eq!(wt["days"].as_array().map(Vec::len), Some(7), "{a}");

    let a = energy(c, &sa, &format!("{q}&device={gas}")).await;
    assert!(a["media"]["gas"].get("fixed_cost").is_none(), "{a}");
    assert!(a["media"].get("water").is_none(), "{a}");
    assert!(close(num(&a["cost"]), 12.32), "{a}");
}

/// With the answer's months (`group=month`), each medium's days stand
/// empty and its months carry their figures and their standing charges:
/// 1 to 28 November, 30,000 L to the 14th at 11.2 kWh/m³ and 32,000 L from
/// the 15th at 11.4 (the contract's example), priced by the home's tariffs.
#[test]
fn a_mediums_months_carry_their_figures_and_standing_charges() {
    let tz = homesm_base::tz::TimeZone::utc();
    let t = crate::energy::tariffs::parse(
        &json!({ "currency": "EUR", "media": { "gas": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.11 }, "standing_charge": { "amount": 0.4, "per": "day" }, "calorific_value": 11.2 },
            { "valid_from": "2026-11-15", "price": { "kind": "fixed", "per_unit": 0.11 }, "standing_charge": { "amount": 0.4, "per": "day" }, "calorific_value": 11.4 },
        ] } } }),
        false,
    )
    .unwrap();
    let (from, to) = (at("2026-11-01T00:00:00Z"), at("2026-11-29T00:00:00Z"));
    let part = Part {
        at: PartRef::new("d_gas_meter", "main"),
        medium: Medium::Gas,
        parent: None,
        visible: true,
        volume: Some(1),
        energy: None,
        flow: false,
        replaces: None,
        from_hour: None,
        until_hour: None,
        replaced_at: None,
        pump: None,
        electricity: Vec::new(),
        electricity_visible: false,
    };
    let volume: BTreeMap<i64, f64> = [
        ("2026-11-10T08:00:00Z", 30_000.0),
        ("2026-11-20T08:00:00Z", 32_000.0),
    ]
    .into_iter()
    .map(|(h, l)| (at(h), l))
    .collect();
    let mut w = Work {
        from,
        to,
        days: crate::energy::days_of(&tz, from, to, to).unwrap(),
        now: to,
        media: Media {
            parts: vec![part],
            volume: vec![volume],
            energy: vec![BTreeMap::new()],
            flags: vec![BTreeMap::new()],
            ..Media::default()
        },
        ..Default::default()
    };
    w.media.gas = crate::energy::tariffs::Pricing::of(&t, "gas", tz.clone())
        .map(|p| Box::new(p) as Box<dyn Priced + Send + Sync>);
    let next = at("2026-12-01T00:00:00Z");
    let (v, cost) = answer(&w, Some(&[(from, next)])).unwrap();
    let g = &v["gas"];
    assert_eq!(g["days"], json!([]), "{v}");
    assert_eq!(
        g["months"],
        json!([{
            "start": format_rfc3339(from),
            "end": format_rfc3339(next),
            "volume_l": 62_000.0,
            "wh": 700_800.0,
            "cost": 77.088,
            "fixed_cost": 11.2,
        }]),
        "{v}"
    );
    assert!(close(num(&g["co2_g"]), 129_241.536), "{v}");
    assert!(
        cost.is_some_and(|(c, cur)| close(c, 77.088 + 11.2) && cur == "EUR"),
        "{v}"
    );
}
