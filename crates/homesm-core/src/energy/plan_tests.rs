//! Tonight's plan: a charger's cheapest hours as one run line, a lamp's
//! evening rule left out, a run left out and taken back through the API,
//! `may_skip` by the right a run by hand needs, a device the asker may not
//! see not named; the best time for a washing machine and a dishwasher, the
//! sunniest between 08:00 and 20:00, else the cheapest where the prices
//! vary, none where they do not or where a rule runs the machine already;
//! what is missing; and a window across the night the clocks go back.
//! A home in London (UTC+1 until 25 October 2026, then UTC); "now" is
//! Tuesday 20 October 2026, 20:30 local, 18:30 UTC, unless a test says
//! otherwise.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

/// 20:30 on Tuesday 20 October 2026 in London.
fn evening() -> i64 {
    at("2026-10-20T19:30:00Z")
}

/// A device of a kind that switches on and off.
fn appliance(id: &str, kind: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("onoff")])],
    )
    .kind(kind)
    .model("Test")
}

/// A forecast device: its parts `hour_1` to `hour_<hours>` of a capability
/// with these values, and with `now` a part `now` too (a price device's).
fn forecast(
    id: &str,
    kind: &str,
    capability: &str,
    values: &[&str],
    hours: usize,
    now: bool,
) -> proto::Device {
    let parts = now
        .then(|| "now".to_owned())
        .into_iter()
        .chain((1..=hours).map(|k| format!("hour_{k}")));
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts
            .map(|p| Part::new(p, vec![PartCapability::new(capability).with_values(values)]))
            .collect(),
    )
    .kind(kind)
    .model("Test")
}

fn prices_device(hours: usize) -> proto::Device {
    forecast(
        "prices",
        "power_grid",
        "electricity_price",
        &["starts", "currency"],
        hours,
        true,
    )
}

fn solar_device(hours: usize) -> proto::Device {
    forecast(
        "solar",
        "solar_forecast",
        "solar_forecast",
        &["power", "starts"],
        hours,
        false,
    )
}

/// Each part `hour_k` of a forecast, read at `read`: it starts `k` hours
/// after the hour `read` is in, with the value `f` gives for its start.
fn ahead(
    id: &str,
    capability: &str,
    value: &str,
    read: i64,
    hours: i64,
    f: impl Fn(i64) -> f64,
) -> Vec<Reading> {
    let first = read.div_euclid(HOUR) * HOUR + HOUR;
    let mut out = Vec::new();
    for k in 1..=hours {
        let start = first + (k - 1) * HOUR;
        let part = format!("hour_{k}");
        out.push(
            Reading::new(id, &part, capability, "starts", Data::Text(format_rfc3339(start)))
                .at(read)
                .quality(Quality::Fresh),
        );
        out.push(
            Reading::new(id, &part, capability, value, Data::Number(f(start)))
                .at(read)
                .quality(Quality::Fresh),
        );
    }
    out
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn asker(core: &Core, person: &str) -> Principal {
    crate::pictures::asker(&lock(&core.model), "p_home", person).unwrap()
}

/// The home's electricity tariff: the price device's hourly price, at 0.30
/// EUR for an hour it gives none.
fn device_tariff(core: &Core) {
    let prices = id_of(core, "prices");
    lock(&core.model).tariffs.set(
        crate::model::FIRST_HOME,
        Some(tariffs::device(&prices, 0.30, "EUR", None)),
    );
}

/// The home's electricity tariff: 0.25 EUR a kWh at every hour.
fn fixed_tariff(core: &Core) {
    lock(&core.model)
        .tariffs
        .set(crate::model::FIRST_HOME, Some(tariffs::fixed(0.25, "EUR", None)));
}

fn turn_on(devices: &[&str]) -> Json {
    json!(
        devices
            .iter()
            .enumerate()
            .map(|(k, d)| json!({ "id": format!("on{k}"), "do": "command", "target": { "device": d, "part": "main" },
                "capability": "onoff", "command": "turn_on" }))
            .collect::<Vec<_>>()
    )
}

fn rule(id: &str, when: Json, devices: &[&str]) -> Json {
    json!({ "format": 1, "type": "rule", "id": id, "name": format!("Rule {id}"), "enabled": true,
        "when": [when], "then": turn_on(devices) })
}

fn daily(id: &str, at: &str, devices: &[&str]) -> Json {
    rule(id, json!({ "id": "t", "kind": "time", "at": at }), devices)
}

/// The charger's rule: the cheapest 3 hours in a row before 07:00.
fn cheapest_night(id: &str, prices: &str, devices: &[&str]) -> Json {
    rule(
        id,
        json!({ "id": "cheap", "kind": "best_hours", "device": prices, "capability": "electricity_price",
            "value": "price", "pick": "lowest", "hours": 3, "in_a_row": true, "until": "07:00" }),
        devices,
    )
}

async fn save(c: &Arc<Core>, s: &str, doc: Json) {
    let r = call(
        c,
        As::Cookie(s),
        None,
        "POST",
        "/automation/rules",
        Some(doc),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

/// Whether `v` fits the contract's `EnergyPlan`.
fn fits(v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::super::tests::conforms(
        &root["components"]["schemas"]["EnergyPlan"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// The plan for `p` at `now`, checked against the contract.
fn plan_of(c: &Arc<Core>, p: &Principal, hours: i64, now: i64) -> Json {
    let v = answer(c, p, hours, now);
    fits(&v);
    v
}

/// Night prices: 0.10 from 01:00 to 04:00 local (00:00 to 03:00 UTC),
/// 0.30 at every other hour.
fn night_cheap(start: i64) -> f64 {
    let hour = start.rem_euclid(24 * HOUR) / HOUR;
    if matches!(hour, 0..=2) { 0.10 } else { 0.30 }
}

#[tokio::test]
async fn a_chargers_cheapest_hours_are_one_run_and_a_lamps_evening_rule_is_none() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            appliance("charger", "ev_charger"),
            appliance("second", "ev_charger"),
            appliance("lamp", "light"),
        ],
        true,
    );
    let (prices, charger, second, lamp) = (
        id_of(c, "prices"),
        id_of(c, "charger"),
        id_of(c, "second"),
        id_of(c, "lamp"),
    );
    device_tariff(c);
    let now = evening();
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 25 * MINUTE,
            36,
            night_cheap,
        ),
    );
    save(c, &sa, cheapest_night("car", &prices, &[&charger, &second])).await;
    save(c, &sa, daily("lamp", "22:00", &[&lamp])).await;
    // Zoe may control the first charger alone.
    let mut devices = BTreeMap::new();
    devices.insert(charger.clone(), Right::Control);
    let zoe = person(
        c,
        "zoe",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;

    let v = plan_of(c, &asker(c, &amy), 24, now);
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "the lamp's 22:00 is no line: {v}");
    let r = &runs[0];
    assert_eq!(r["rule"], json!("car"));
    assert_eq!(r["name"], json!("Rule car"));
    // 01:00 to 04:00 local.
    assert_eq!(r["at"], json!("2026-10-21T00:00:00.000Z"), "{v}");
    assert_eq!(r["until"], json!("2026-10-21T03:00:00.000Z"), "{v}");
    assert_eq!(r["why"], json!("cheapest"));
    assert_eq!(r["devices"], json!([charger, second]));
    assert_eq!(r["skipped"], json!(false));
    assert_eq!(r["may_skip"], json!(true));
    assert_eq!(v["from"], json!(format_rfc3339(now)));
    assert_eq!(v["to"], json!(format_rfc3339(now + 24 * HOUR)));
    assert_eq!(v["as_of"], json!(format_rfc3339(now - 25 * MINUTE)));
    assert_eq!(v["missing"], json!([]), "{v}");
    // A device the asker may not see is not named; the run is still theirs.
    let v = plan_of(c, &asker(c, &zoe), 24, now);
    assert_eq!(v["runs"][0]["devices"], json!([charger]), "{v}");
    assert_eq!(v["runs"][0]["may_skip"], json!(true));
}

#[tokio::test]
async fn may_skip_needs_the_right_a_run_by_hand_needs() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![appliance("boiler", "water_heater")], true);
    let boiler = id_of(c, "boiler");
    save(c, &sa, daily("water", "03:30", &[&boiler])).await;
    let mut devices = BTreeMap::new();
    devices.insert(boiler.clone(), Right::See);
    let mia = person(
        c,
        "mia",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    let v = plan_of(c, &asker(c, &mia), 24, evening());
    let r = &v["runs"][0];
    assert_eq!(r["why"], json!("time"), "{v}");
    assert_eq!(r["devices"], json!([boiler]));
    assert_eq!(r["may_skip"], json!(false), "{v}");
    assert!(r.get("until").is_none(), "{r}");
    // No price at all: the plan says so.
    assert_eq!(v["missing"], json!(["price"]), "{v}");
    assert_eq!(v["as_of"], Json::Null);
}

/// A time of day six hours from now on the home's clock, on the hour.
fn later() -> String {
    let c = TimeZone::named("Europe/London").unwrap().civil(now_ms());
    format!("{:02}:00", (c.hour + 6) % 24)
}

async fn plan_api(c: &Arc<Core>, s: &str, q: &str) -> Json {
    let r = call(
        c,
        As::Cookie(s),
        None,
        "GET",
        &format!("/energy/plan{q}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits(&r.json);
    r.json
}

#[tokio::test]
async fn not_tonight_leaves_the_run_out_and_undo_brings_it_back() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![appliance("charger", "ev_charger")], true);
    let charger = id_of(c, "charger");
    save(c, &sa, daily("car", &later(), &[&charger])).await;
    let v = plan_api(c, &sa, "").await;
    let r = &v["runs"][0];
    assert_eq!(r["skipped"], json!(false), "{v}");
    assert_eq!(r["may_skip"], json!(true), "{v}");
    let at = r["at"].clone();
    let s = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/rules/car/skip",
        Some(json!({ "at": at })),
        &[],
    )
    .await;
    assert_eq!(s.status, StatusCode::CREATED, "{}", s.json);
    let v = plan_api(c, &sa, "").await;
    assert_eq!(v["runs"][0]["skipped"], json!(true), "{v}");
    assert_eq!(v["runs"][0]["at"], at, "the line stays, left out");
    let u = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        &format!("/automation/rules/car/skip?at={}", at.as_str().unwrap()),
        None,
        &[],
    )
    .await;
    assert_eq!(u.status, StatusCode::NO_CONTENT, "{}", u.json);
    let v = plan_api(c, &sa, "?hours=48").await;
    assert_eq!(v["runs"][0]["skipped"], json!(false), "{v}");
    assert_eq!(v["runs"].as_array().unwrap().len(), 2, "two days: {v}");
    for q in ["?hours=0", "?hours=49"] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "GET",
            &format!("/energy/plan{q}"),
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{q}: {}", r.json);
        assert_eq!(r.json["error"]["field"], json!("/hours"));
    }
}

/// Solar power expected on 21 October (UTC hours): the most at 07:00 local
/// (06:00 UTC, before 08:00) and at 20:00 local (19:00 UTC, a window that
/// would end after 20:00), then 12:00 to 14:00 local; nothing at night.
fn sunny(start: i64) -> f64 {
    let day = start.div_euclid(24 * HOUR);
    if day != at("2026-10-21T01:00:00Z") / (24 * HOUR) {
        return 0.0;
    }
    match start.rem_euclid(24 * HOUR) / HOUR {
        6 | 19 => 9000.0,
        7 => 100.0,
        8..=10 | 14..=16 => 1000.0,
        11 | 12 => 3500.0,
        13 => 2000.0,
        _ => 0.0,
    }
}

#[tokio::test]
async fn with_a_solar_forecast_the_sunniest_window_between_8_and_20() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            solar_device(48),
            appliance("washer", "washer"),
            appliance("dishwasher", "dishwasher"),
        ],
        true,
    );
    let (washer, dishwasher) = (id_of(c, "washer"), id_of(c, "dishwasher"));
    device_tariff(c);
    let now = evening();
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 25 * MINUTE,
            36,
            night_cheap,
        ),
    );
    c.module_readings(
        MODULE,
        ahead("solar", "solar_forecast", "power", now - 10 * MINUTE, 48, sunny),
    );
    let v = plan_of(c, &asker(c, &amy), 48, now);
    assert_eq!(v["runs"], json!([]));
    // Prices reach 36 hours, so short of the 48.
    assert_eq!(v["missing"], json!(["price"]), "{v}");
    assert_eq!(v["as_of"], json!(format_rfc3339(now - 10 * MINUTE)));
    assert_eq!(
        v["best"],
        json!([
            { "kind": "washer", "devices": [washer], "from": "2026-10-21T11:00:00.000Z", "to": "2026-10-21T13:00:00.000Z",
              "why": "sunniest", "mean_solar_w": 3500.0 },
            { "kind": "dishwasher", "devices": [dishwasher], "from": "2026-10-21T11:00:00.000Z", "to": "2026-10-21T14:00:00.000Z",
              "why": "sunniest", "mean_solar_w": 3000.0 },
        ]),
        "{v}"
    );
}

/// A device that measures power and energy: a grid meter or an inverter.
fn measuring(id: &str, kind: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![
                PartCapability::new("power_measurement"),
                PartCapability::new("energy_meter"),
            ],
        )],
    )
    .kind(kind)
    .model("Test")
}

fn role(c: &Core, mdev: &str, role: crate::energy::live::Role) {
    c.energy_live.test_role(
        &id_of(c, mdev),
        "main",
        crate::energy::live::Counting {
            role: Some(role),
            asked: None,
            invert: false,
            top: true,
        },
    );
}

#[tokio::test]
async fn a_child_who_may_not_see_the_grid_gets_the_cheapest_and_no_solar_figure() {
    use crate::energy::live::Role;
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            solar_device(24),
            measuring("p1", "power_meter"),
            measuring("sun", "solar_inverter"),
            appliance("washer", "washer"),
        ],
        true,
    );
    let (washer, solar, inverter) = (id_of(c, "washer"), id_of(c, "solar"), id_of(c, "sun"));
    role(c, "p1", Role::Grid);
    role(c, "sun", Role::Solar);
    device_tariff(c);
    let now = evening();
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 25 * MINUTE,
            36,
            night_cheap,
        ),
    );
    // A solar forecast of 24 hours, short of the 48.
    c.module_readings(
        MODULE,
        ahead("solar", "solar_forecast", "power", now - 10 * MINUTE, 24, sunny),
    );
    // Amy may see the grid: the sun is hers.
    let v = plan_of(c, &asker(c, &amy), 48, now);
    assert_eq!(v["best"][0]["why"], json!("sunniest"), "{v}");
    assert_eq!(v["missing"], json!(["price", "solar_forecast"]), "{v}");
    assert_eq!(v["as_of"], json!(format_rfc3339(now - 10 * MINUTE)));
    // Kim, a child, may run the washer and see the forecast device and the
    // inverter, not the grid's meter: the cheapest, no solar figure, and
    // the solar forecast neither read nor named missing.
    let mut devices = BTreeMap::new();
    devices.insert(washer.clone(), Right::Control);
    devices.insert(solar, Right::See);
    devices.insert(inverter, Right::See);
    let kim = person(
        c,
        "kim",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    let v = plan_of(c, &asker(c, &kim), 48, now);
    assert_eq!(
        v["best"],
        json!([
            { "kind": "washer", "devices": [washer], "from": "2026-10-21T00:00:00.000Z", "to": "2026-10-21T02:00:00.000Z",
              "why": "cheapest", "mean_price": 0.1, "currency": "EUR" },
        ]),
        "{v}"
    );
    assert_eq!(v["missing"], json!(["price"]), "{v}");
    assert_eq!(v["as_of"], json!(format_rfc3339(now - 25 * MINUTE)), "{v}");
}

#[tokio::test]
async fn without_sun_the_cheapest_where_prices_vary_and_none_where_they_do_not() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            appliance("washer", "washer"),
            appliance("dishwasher", "dishwasher"),
            appliance("dryer", "dryer"),
        ],
        true,
    );
    let (washer, dishwasher, dryer) = (id_of(c, "washer"), id_of(c, "dishwasher"), id_of(c, "dryer"));
    device_tariff(c);
    let now = evening();
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 25 * MINUTE,
            36,
            night_cheap,
        ),
    );
    // The dryer runs at 14:00 by a rule of its own: no best time for it.
    save(c, &sa, daily("dry", "14:00", &[&dryer])).await;
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["runs"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["runs"][0]["devices"], json!([dryer]));
    assert_eq!(
        v["best"],
        json!([
            { "kind": "washer", "devices": [washer], "from": "2026-10-21T00:00:00.000Z", "to": "2026-10-21T02:00:00.000Z",
              "why": "cheapest", "mean_price": 0.1, "currency": "EUR" },
            { "kind": "dishwasher", "devices": [dishwasher], "from": "2026-10-21T00:00:00.000Z", "to": "2026-10-21T03:00:00.000Z",
              "why": "cheapest", "mean_price": 0.1, "currency": "EUR" },
        ]),
        "{v}"
    );
    assert_eq!(v["missing"], json!([]), "{v}");
    // Prices within 5 % of each other: no best time.
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 5 * MINUTE,
            36,
            |s| {
                if night_cheap(s) < 0.2 { 0.30 } else { 0.31 }
            },
        ),
    );
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["best"], json!([]), "{v}");
    // A home at its fixed price alone: nothing to choose, nothing missing.
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    fixed_tariff(c);
    c.module_devices(MODULE, vec![appliance("washer", "washer")], true);
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["best"], json!([]), "{v}");
    assert_eq!(v["missing"], json!([]), "{v}");
    assert_eq!(v["as_of"], Json::Null);
}

#[tokio::test]
async fn a_washer_the_asker_may_not_see_has_no_line_and_prices_that_end_early_are_missing() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            appliance("washer", "washer"),
            appliance("lamp", "light"),
        ],
        true,
    );
    let lamp = id_of(c, "lamp");
    device_tariff(c);
    let now = evening();
    // Prices for the next 4 hours only: 19:00 to 23:00 UTC.
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 25 * MINUTE,
            4,
            night_cheap,
        ),
    );
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["missing"], json!(["price"]), "{v}");
    // Within those hours prices do not vary: no best time.
    assert_eq!(v["best"], json!([]), "{v}");
    let v = plan_of(c, &asker(c, &amy), 4, now);
    assert_eq!(v["missing"], json!([]), "4 hours are covered: {v}");
    let mut devices = BTreeMap::new();
    devices.insert(lamp, Right::Control);
    let zoe = person(
        c,
        "zoe",
        Rights {
            home: Right::None,
            devices,
            ..Default::default()
        },
    )
    .await;
    c.module_readings(
        MODULE,
        ahead(
            "prices",
            "electricity_price",
            "price",
            now - 5 * MINUTE,
            36,
            night_cheap,
        ),
    );
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["best"].as_array().unwrap().len(), 1, "{v}");
    let v = plan_of(c, &asker(c, &zoe), 24, now);
    assert_eq!(v["best"], json!([]), "Zoe sees no washer: {v}");
}

/// The night the clocks go back: Saturday 24 October 2026, 22:30 local
/// (UTC+2, 20:30 UTC); at 03:00 local (01:00 UTC) the clocks go back to
/// 02:00, UTC+1. The sunniest hours are 07:00 and 08:00 UTC: 08:00 and 09:00
/// local after the change (09:00 and 10:00 by the summer's clock), the
/// first of them at 07:00 by the winter's, so before 08:00.
#[tokio::test]
async fn a_window_across_the_night_the_clocks_go_back() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            solar_device(48),
            appliance("washer", "washer"),
            appliance("boiler", "water_heater"),
        ],
        true,
    );
    let (washer, boiler) = (id_of(c, "washer"), id_of(c, "boiler"));
    let now = at("2026-10-24T21:30:00Z");
    let day = at("2026-10-25T01:00:00Z");
    c.module_readings(
        MODULE,
        ahead(
            "solar",
            "solar_forecast",
            "power",
            now - 10 * MINUTE,
            48,
            |s| match (s - day) / HOUR {
                6 | 7 => 9000.0,
                8 => 0.0,
                9..=15 => 1000.0,
                _ => 0.0,
            },
        ),
    );
    // 01:30 happens twice that night; the rule runs once.
    save(c, &sa, daily("water", "01:30", &[&boiler])).await;
    let v = plan_of(c, &asker(c, &amy), 24, now);
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{v}");
    assert_eq!(runs[0]["at"], json!("2026-10-25T00:30:00.000Z"), "{v}");
    assert_eq!(v["to"], json!("2026-10-25T21:30:00.000Z"));
    // 08:00 UTC is 08:00 local by the winter's clock: 08:00 to 10:00.
    assert_eq!(v["best"][0]["devices"], json!([washer]), "{v}");
    assert_eq!(v["best"][0]["from"], json!("2026-10-25T08:00:00.000Z"), "{v}");
    assert_eq!(v["best"][0]["to"], json!("2026-10-25T10:00:00.000Z"), "{v}");
    assert_eq!(v["best"][0]["mean_solar_w"], json!(4500.0), "{v}");
    assert_eq!(v["missing"], json!(["price"]), "{v}");
}

#[test]
fn the_dearest_window_must_be_more_than_5_percent_above_the_cheapest() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let now = evening();
    let first = now.div_euclid(HOUR) * HOUR + HOUR;
    let hourly = |list: &[f64]| Hourly {
        by: list
            .iter()
            .enumerate()
            .map(|(k, x)| (first + k as i64 * HOUR, *x))
            .collect(),
        newest: None,
    };
    let to = now + 24 * HOUR;
    // 0.3145 is 4.8 % above 0.30: none; 0.3155 is 5.2 % above it (4.9 % below
    // 0.3155): the cheapest; 0.32, 6.7 % above: the cheapest.
    assert!(best_window(&tz, None, &hourly(&[0.3145, 0.3145, 0.30, 0.30]), 2, now, to).is_none());
    let b = best_window(&tz, None, &hourly(&[0.3155, 0.3155, 0.30, 0.30]), 2, now, to);
    assert!(matches!(b, Some(Best::Cheapest { from, .. }) if from == first + 2 * HOUR));
    let b = best_window(&tz, None, &hourly(&[0.32, 0.32, 0.30, 0.30]), 2, now, to);
    assert!(matches!(b, Some(Best::Cheapest { from, .. }) if from == first + 2 * HOUR));
    // Negative prices compare as well: -0.05 is cheaper than 0.
    let b = best_window(&tz, None, &hourly(&[0.0, 0.0, -0.05, -0.05]), 2, now, to);
    assert!(matches!(b, Some(Best::Cheapest { price, .. }) if (price + 0.05).abs() < 1e-9));
    // A window must fit before `to`, and a solar forecast of no sun gives way.
    assert!(best_window(&tz, None, &hourly(&[0.10, 0.30]), 2, now, first + HOUR).is_none());
    let dark = hourly(&[0.0; 24]);
    let b = best_window(&tz, Some(&dark), &hourly(&[0.32, 0.32, 0.30, 0.30]), 2, now, to);
    assert!(matches!(b, Some(Best::Cheapest { .. })));
}

#[tokio::test]
async fn a_price_meter_with_no_hours_ahead_leaves_the_fixed_price() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    fixed_tariff(c);
    // A meter that reports only its price now: no part `hour_1`, ….
    c.module_devices(
        MODULE,
        vec![prices_device(0), appliance("washer", "washer")],
        true,
    );
    let now = evening();
    c.module_readings(
        MODULE,
        vec![
            Reading::new("prices", "now", "electricity_price", "price", Data::Number(0.31))
                .at(now - MINUTE)
                .quality(Quality::Fresh),
        ],
    );
    let v = plan_of(c, &asker(c, &amy), 24, now);
    assert_eq!(v["missing"], json!([]), "the fixed price for every hour: {v}");
    assert_eq!(v["best"], json!([]), "a flat price: {v}");
    assert_eq!(v["as_of"], Json::Null);
}

#[tokio::test]
async fn more_runs_than_the_plan_gives_are_said() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![appliance("boiler", "water_heater")], true);
    let boiler = id_of(c, "boiler");
    for k in 0..10 {
        save(
            c,
            &sa,
            daily(&format!("w{k}"), &format!("03:{:02}", k * 5), &[&boiler]),
        )
        .await;
    }
    let v = plan_of(c, &asker(c, &amy), 24, evening());
    assert_eq!(v["runs"].as_array().unwrap().len(), 10);
    assert_eq!(v["more"], json!(false), "ten are all of them: {v}");
    save(c, &sa, daily("w10", "04:00", &[&boiler])).await;
    let v = plan_of(c, &asker(c, &amy), 24, evening());
    assert_eq!(v["runs"].as_array().unwrap().len(), 10);
    assert_eq!(v["more"], json!(true), "{v}");
    assert_eq!(v["runs"][9]["rule"], json!("w9"), "the earliest ten: {v}");
}

/// Prices from the hour `now` is in: the price now at its start, and part
/// `hour_k` at each hour after it, by `f` of the hour's place (0 is now's).
fn prices_from_now(now: i64, f: impl Fn(i64) -> f64) -> Vec<Reading> {
    let h0 = now.div_euclid(HOUR) * HOUR;
    let mut out = Vec::new();
    for k in 0..=36 {
        let part = if k == 0 {
            "now".to_owned()
        } else {
            format!("hour_{k}")
        };
        for (value, data) in [
            ("starts", Data::Text(format_rfc3339(h0 + k * HOUR))),
            ("price", Data::Number(f(k))),
        ] {
            out.push(
                Reading::new("prices", &part, "electricity_price", value, data)
                    .at(now)
                    .quality(Quality::Fresh),
            );
        }
    }
    out
}

/// A time of day of the home's, on the hour, `hours` from now.
fn hours_on(hours: i64) -> String {
    let c = TimeZone::named("Europe/London")
        .unwrap()
        .civil(now_ms() + hours * HOUR);
    format!("{:02}:00", c.hour)
}

#[tokio::test]
async fn a_run_that_has_begun_is_a_running_line_and_its_machine_gets_no_best_time() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            prices_device(36),
            appliance("washer", "washer"),
            appliance("dishwasher", "dishwasher"),
        ],
        true,
    );
    let (prices, washer) = (id_of(c, "prices"), id_of(c, "washer"));
    device_tariff(c);
    let now = now_ms();
    let h0 = now.div_euclid(HOUR) * HOUR;
    // The cheapest 3 hours in a row begin with the hour now is in.
    c.module_readings(MODULE, prices_from_now(now, |k| if k < 3 { 0.05 } else { 0.30 }));
    let mut doc = cheapest_night("wash", &prices, &[&washer]);
    doc["when"][0]["until"] = json!(hours_on(20));
    save(c, &sa, doc).await;
    let v = plan_api(c, &sa, "").await;
    let r = &v["runs"][0];
    assert_eq!(r["rule"], json!("wash"), "{v}");
    assert_eq!(r["at"], json!(format_rfc3339(h0)), "{v}");
    assert_eq!(r["until"], json!(format_rfc3339(h0 + 3 * HOUR)), "{v}");
    assert_eq!(r["running"], json!(true), "{v}");
    assert_eq!(r["may_skip"], json!(false), "it can no longer be left out: {v}");
    // Not again among the coming (the next stretch's run comes after it).
    let again = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .any(|x| x["at"] == r["at"]);
    assert!(!again, "{v}");
    let kinds: Vec<&Json> = v["best"].as_array().unwrap().iter().map(|b| &b["kind"]).collect();
    assert_eq!(kinds, [&json!("dishwasher")], "the washer runs: {v}");
}

#[tokio::test]
async fn undo_takes_back_the_skip_after_the_forecast_moved_the_run() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![prices_device(36), appliance("charger", "ev_charger")],
        true,
    );
    let (prices, charger) = (id_of(c, "prices"), id_of(c, "charger"));
    let now = now_ms();
    let h0 = now.div_euclid(HOUR) * HOUR;
    // The cheapest 3 in a row from 2 hours on.
    c.module_readings(
        MODULE,
        prices_from_now(now, |k| if (2..5).contains(&k) { 0.10 } else { 0.30 }),
    );
    let mut doc = cheapest_night("car", &prices, &[&charger]);
    doc["when"][0]["until"] = json!(hours_on(20));
    save(c, &sa, doc).await;
    let v = plan_api(c, &sa, "").await;
    assert_eq!(v["runs"][0]["at"], json!(format_rfc3339(h0 + 2 * HOUR)), "{v}");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/automation/rules/car/skip",
        Some(json!({ "at": v["runs"][0]["at"] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // The forecast moves the run to 6 hours on: still left out.
    c.module_readings(
        MODULE,
        prices_from_now(now, |k| if (6..9).contains(&k) { 0.05 } else { 0.30 }),
    );
    let v = plan_api(c, &sa, "").await;
    let moved = v["runs"][0]["at"].clone();
    assert_eq!(moved, json!(format_rfc3339(h0 + 6 * HOUR)), "{v}");
    assert_eq!(v["runs"][0]["skipped"], json!(true), "{v}");
    // Undo with the line's moment as it is now.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "DELETE",
        &format!("/automation/rules/car/skip?at={}", moved.as_str().unwrap()),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let v = plan_api(c, &sa, "").await;
    assert_eq!(v["runs"][0]["skipped"], json!(false), "{v}");
}

#[tokio::test]
async fn two_solar_forecasts_add_up_over_the_hours_both_cover() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let west = forecast(
        "west",
        "solar_forecast",
        "solar_forecast",
        &["power", "starts"],
        48,
        false,
    );
    c.module_devices(
        MODULE,
        vec![solar_device(48), west, appliance("washer", "washer")],
        true,
    );
    let now = evening();
    let noon =
        |day: &str, s: i64| s == at(&format!("{day}T11:00:00Z")) || s == at(&format!("{day}T12:00:00Z"));
    // The east roof: 1,000 W at noon on the 21st, 9,000 W on the 22nd.
    c.module_readings(
        MODULE,
        ahead("solar", "solar_forecast", "power", now - 10 * MINUTE, 48, |s| {
            if noon("2026-10-21", s) {
                1000.0
            } else if noon("2026-10-22", s) {
                9000.0
            } else {
                0.0
            }
        }),
    );
    // The west roof: 1,500 W at noon on the 21st; nothing said of the 22nd.
    c.module_readings(
        MODULE,
        ahead("west", "solar_forecast", "power", now - 10 * MINUTE, 24, |s| {
            if noon("2026-10-21", s) { 1500.0 } else { 0.0 }
        }),
    );
    let v = plan_of(c, &asker(c, &amy), 48, now);
    let b = &v["best"][0];
    assert_eq!(b["from"], json!("2026-10-21T11:00:00.000Z"), "{v}");
    assert_eq!(b["mean_solar_w"], json!(2500.0), "the two added up: {v}");
    // Added up, the forecast ends with the west roof's, 24 hours on.
    assert_eq!(v["missing"], json!(["price", "solar_forecast"]), "{v}");
}

#[tokio::test]
async fn an_hour_of_a_forecast_that_has_begun_is_never_offered() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![prices_device(36), appliance("washer", "washer")],
        true,
    );
    device_tariff(c);
    let now = evening();
    // Read an hour ago: its hour_1 is the hour now is in, 18:00 UTC, the cheapest.
    c.module_readings(
        MODULE,
        ahead("prices", "electricity_price", "price", now - HOUR, 36, |s| {
            if s == at("2026-10-20T19:00:00Z") {
                0.01
            } else if s == at("2026-10-20T22:00:00Z") {
                0.10
            } else {
                0.30
            }
        }),
    );
    let v = plan_of(c, &asker(c, &amy), 24, now);
    let b = &v["best"][0];
    assert_eq!(
        b["from"],
        json!("2026-10-20T21:00:00.000Z"),
        "18:00 has begun: {v}"
    );
    assert_eq!(b["mean_price"], json!(0.2), "{v}");
}
