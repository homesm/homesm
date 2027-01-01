//! Energy: cost per device part over a day, a week, a month and a chosen
//! period at the home's fixed price, through the API as the program serves
//! it; the fixed daily charge in the home's totals and not in one device's;
//! estimates from on and off and level history, a day the clocks change
//! included; an hourly price; who may set an estimate on which part;
//! negative prices, prices carried forward, a price in another currency
//! refused, chargers counted, and a helper on a part with a meter of its
//! own left out.

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, hold_db, home, person, session, settle};
use crate::model::{FIRST_HOME, Rights};

const MODULE: &str = "zigbee";

mod compare;

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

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

fn reading(id: &str, cap: &str, value: &str, data: Data, t: &str) -> Reading {
    Reading::new(id, "main", cap, value, data)
        .at(at(t))
        .quality(Quality::Fresh)
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// An answer's period.
fn span(v: &Json) -> (i64, i64) {
    let t = |k: &str| v[k].as_str().and_then(parse_rfc3339).unwrap_or_default();
    (t("from"), t("to"))
}

fn wh(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// The first home's tariff, the installation's default: a fixed price from
/// the start, with a daily standing charge.
fn set_fixed(c: &Core, price: f64, currency: &str, daily: Option<f64>) {
    lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::fixed(price, currency, daily)));
}

/// The first home's tariff: a device's hourly price as it gives it, at
/// `fallback` for an hour it gives none.
fn set_device_price(c: &Core, device: &str, fallback: f64, currency: &str) {
    lock(&c.model).tariffs.set(
        FIRST_HOME,
        Some(tariffs::device(device, fallback, currency, None)),
    );
}

/// The first home's daily standing charge of its first electricity tariff.
fn daily_charge(c: &Core) -> Option<f64> {
    let m = lock(&c.model);
    let (t, _) = m.tariffs.of(FIRST_HOME)?;
    t.of(tariffs::ELECTRICITY).first()?.standing.map(|s| s.amount)
}

/// What an answer is priced by: one tariff from the start.
fn pricing(t: tariffs::Tariffs, tz: &TimeZone) -> Option<tariffs::Pricing> {
    tariffs::Pricing::new(&t, tz.clone())
}

/// A plug that measures, a lamp that dims, a television and a relay, on a
/// Tuesday in October (summer time, UTC+2): the plug counts 300 Wh; the
/// lamp (10 W) is on from 18:00 to 20:30 UTC, at 50 % for the first hour;
/// the television (100 W) from 20:00 to 22:00.
#[tokio::test]
async fn cost_per_device_over_periods_with_the_daily_charge() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.25, "EUR", Some(0.5));
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device("lamp", "light", &["onoff", "level"]),
            device("tv", "tv", &["onoff"]),
            device("relay", "switch", &["onoff"]),
            device("spare", "light", &["onoff"]),
        ],
        true,
    );
    let (plug, lamp, tv, relay, spare) = (
        id_of(c, "plug"),
        id_of(c, "lamp"),
        id_of(c, "tv"),
        id_of(c, "relay"),
        id_of(c, "spare"),
    );

    // Who may take an estimate: not a part that measures.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{plug}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 5 } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/parts/main/estimate", "{}", r.json);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 0 } } } })),
        &[],
    )
    .await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/estimate/watts",
        "{}",
        r.json
    );
    for (d, w) in [(&lamp, 10.0), (&tv, 100.0)] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/devices/{d}"),
            Some(json!({ "parts": { "main": { "estimate": { "watts": w } } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert_eq!(
            r.json["parts"][0]["estimate"],
            json!({ "watts": w }),
            "{}",
            r.json
        );
    }
    // A name given later keeps the estimate.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{lamp}"),
        Some(json!({ "parts": { "main": { "name": "Ceiling" } } })),
        &[],
    )
    .await;
    assert_eq!(
        r.json["parts"][0]["estimate"],
        json!({ "watts": 10.0 }),
        "{}",
        r.json
    );

    c.module_readings(
        MODULE,
        vec![
            reading(
                "plug",
                "energy_meter",
                "imported",
                Data::Number(1000.0),
                "2026-10-13T10:30:00Z",
            ),
            reading(
                "plug",
                "energy_meter",
                "imported",
                Data::Number(1100.0),
                "2026-10-13T11:30:00Z",
            ),
            reading(
                "plug",
                "energy_meter",
                "imported",
                Data::Number(1300.0),
                "2026-10-13T12:30:00Z",
            ),
        ],
    );
    for (r, t) in [
        (
            vec![
                ("lamp", "onoff", Data::Bool(true)),
                ("lamp", "level", Data::Number(50.0)),
            ],
            "2026-10-13T19:00:00Z",
        ),
        (
            vec![("lamp", "level", Data::Number(100.0))],
            "2026-10-13T20:00:00Z",
        ),
        (vec![("tv", "onoff", Data::Bool(true))], "2026-10-13T21:00:00Z"),
        (vec![("lamp", "onoff", Data::Bool(false))], "2026-10-13T21:30:00Z"),
        (vec![("tv", "onoff", Data::Bool(false))], "2026-10-13T23:00:00Z"),
    ] {
        let list = r
            .into_iter()
            .map(|(d, cap, x)| {
                let value = if cap == "onoff" { "on" } else { "level" };
                reading(d, cap, value, x, t)
            })
            .collect();
        c.module_readings(MODULE, list);
    }
    c.flush(true).await;

    let get = |q: String| {
        let (c, sa) = (c.clone(), sa.clone());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "GET",
                &format!("/energy?{q}"),
                None,
                &[],
            )
            .await
        }
    };

    // The day: 300 Wh measured, 20 + 200 Wh estimated, at 0.25 EUR/kWh,
    // and one day's charge.
    let r = get("period=day&at=2026-10-13T13:00:00Z".into()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let d = &r.json;
    assert_eq!(span(d), (at("2026-10-12T23:00:00Z"), at("2026-10-13T23:00:00Z")));
    assert!(close(wh(d, "measured_wh"), 300.0), "{d}");
    assert!(close(wh(d, "estimated_wh"), 220.0), "{d}");
    assert_eq!(d["currency"], "EUR");
    assert_eq!(d["price"], "fixed");
    assert!(close(wh(d, "energy_cost"), 0.13), "{d}");
    assert!(close(wh(d, "fixed_cost"), 0.5), "{d}");
    assert_eq!(d["days_charged"], 1);
    assert!(close(wh(d, "cost"), 0.63), "{d}");
    let order: Vec<&str> = d["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["device"].as_str())
        .collect();
    assert_eq!(
        order,
        vec![plug.as_str(), tv.as_str(), lamp.as_str()],
        "the most costly first: {d}"
    );
    let l = &d["parts"][2];
    assert_eq!(
        (
            l["estimated"].as_bool(),
            l["watts"].as_f64(),
            l["by_level"].as_bool()
        ),
        (Some(true), Some(10.0), Some(true))
    );
    assert!(
        close(wh(l, "wh"), 20.0),
        "half an hour at 50 %, then 1.5 hours at full: {l}"
    );
    assert!(close(wh(l, "cost"), 0.005), "{l}");
    assert_eq!(d["parts"][1]["by_level"], false, "a television does not dim");
    assert_eq!(d["parts"][0]["estimated"], false);
    assert_eq!(d["days"].as_array().map(Vec::len), Some(1));
    assert!(
        close(wh(&d["days"][0], "measured_wh"), 300.0) && close(wh(&d["days"][0], "estimated_wh"), 220.0),
        "{d}"
    );
    let unmetered: Vec<(&str, Option<f64>)> = d["unmetered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["device"].as_str().unwrap_or_default(),
                u["suggested_watts"].as_f64(),
            )
        })
        .collect();
    let mut want = vec![(relay.as_str(), None), (spare.as_str(), Some(8.0))];
    want.sort_by(|a, b| a.0.cmp(b.0));
    let mut got = unmetered.clone();
    got.sort_by(|a, b| a.0.cmp(b.0));
    assert_eq!(got, want, "a switch has no typical power, a light 8 W");

    // The week (Monday to Sunday) and the month: the same energy, a charge
    // for each day; October has 31 days and a change of the clocks.
    let r = get("period=week&at=2026-10-13T13:00:00Z".into()).await;
    assert_eq!(span(&r.json).0, at("2026-10-11T23:00:00Z"), "{}", r.json);
    assert_eq!(r.json["days_charged"], 7);
    assert!(close(wh(&r.json, "cost"), 0.13 + 3.5), "{}", r.json);
    let r = get("period=month&at=2026-10-13T13:00:00Z".into()).await;
    assert_eq!(
        span(&r.json),
        (at("2026-09-30T23:00:00Z"), at("2026-11-01T00:00:00Z"))
    );
    assert_eq!(r.json["days_charged"], 31);
    assert_eq!(r.json["days"].as_array().map(Vec::len), Some(31));
    assert!(close(wh(&r.json, "fixed_cost"), 15.5), "{}", r.json);
    assert!(close(wh(&r.json, "measured_wh"), 300.0), "{}", r.json);

    // One device: its parts, no fixed charges.
    let r = get(format!("period=day&at=2026-10-13T13:00:00Z&device={lamp}")).await;
    assert_eq!(r.json["parts"].as_array().map(Vec::len), Some(1), "{}", r.json);
    assert!(
        close(wh(&r.json, "estimated_wh"), 20.0) && close(wh(&r.json, "measured_wh"), 0.0),
        "{}",
        r.json
    );
    assert!(
        r.json.get("fixed_cost").is_none() && close(wh(&r.json, "cost"), 0.005),
        "{}",
        r.json
    );

    // A chosen period, in whole hours: 18:10 to 19:20 is 18:00 to 20:00.
    let r = get("from=2026-10-13T19:10:00Z&to=2026-10-13T20:20:00Z".into()).await;
    assert_eq!(
        span(&r.json),
        (at("2026-10-13T19:00:00Z"), at("2026-10-13T21:00:00Z"))
    );
    assert!(close(wh(&r.json, "estimated_wh"), 15.0), "{}", r.json);
    assert_eq!(r.json["days_charged"], 1);
    let r = get("from=2026-01-01T01:00:00Z&to=2027-03-01T01:00:00Z".into()).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/to"))
    );
    let r = get("period=fortnight".into()).await;
    assert_eq!(r.json["error"]["field"], "/period");

    // Without a tariff: energy only.
    lock(&c.model).tariffs.set(FIRST_HOME, None);
    let r = get("period=day&at=2026-10-13T13:00:00Z".into()).await;
    for k in ["cost", "energy_cost", "fixed_cost", "currency", "price"] {
        assert!(r.json.get(k).is_none(), "{k}: {}", r.json);
    }
    assert!(r.json["parts"][0].get("cost").is_none(), "{}", r.json);
    assert!(close(wh(&r.json, "measured_wh"), 300.0));

    // A person who sees one device sees its energy alone.
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(tv.clone(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "GET",
        "/energy?period=day&at=2026-10-13T13:00:00Z",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["parts"].as_array().map(Vec::len), Some(1), "{}", r.json);
    assert!(
        close(wh(&r.json, "measured_wh"), 0.0) && close(wh(&r.json, "estimated_wh"), 200.0),
        "{}",
        r.json
    );
    let r = call(
        c,
        As::Cookie(&sb),
        None,
        "PATCH",
        &format!("/devices/{tv}"),
        Some(json!({ "parts": { "main": { "estimate": null } } })),
        &[],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "setting one needs configure: {}",
        r.json
    );

    // An estimate removed: the part can be estimated again.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{tv}"),
        Some(json!({ "parts": { "main": { "estimate": null } } })),
        &[],
    )
    .await;
    assert!(r.json["parts"][0].get("estimate").is_none(), "{}", r.json);
    let r = get("period=day&at=2026-10-13T13:00:00Z".into()).await;
    assert!(
        r.json["unmetered"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["device"] == tv.as_str() && u["suggested_watts"] == 80.0),
        "{}",
        r.json
    );
}

/// A home billed in a currency of many units to the euro (rupiah, won)
/// sets its real price and charge, as a price device in that currency
/// gives them: up to 100,000 a kWh, as `electricity_price` allows (and
/// down to -100,000, as every price), and 1,000,000 a day.
#[tokio::test]
async fn a_home_billed_in_rupiah_sets_its_real_price() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let patch = |body: Json| {
        let (c, sa) = (c.clone(), sa.clone());
        async move { call(&c, As::Cookie(&sa), None, "PATCH", "/system", Some(body), &[]).await }
    };
    let r = patch(json!({ "energy": { "price_per_kwh": 1444.7, "currency": "IDR", "daily_charge": 5000 } }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["energy"],
        json!({ "price_per_kwh": 1444.7, "currency": "IDR", "daily_charge": 5000.0 })
    );
    for (body, field) in [
        (
            json!({ "price_per_kwh": 100_001, "currency": "IDR" }),
            "/energy/price_per_kwh",
        ),
        (
            json!({ "price_per_kwh": -100_001, "currency": "IDR" }),
            "/energy/price_per_kwh",
        ),
        (
            json!({ "price_per_kwh": 1444, "currency": "IDR", "daily_charge": 1_000_001 }),
            "/energy/daily_charge",
        ),
    ] {
        let r = patch(json!({ "energy": body })).await;
        assert_eq!(r.json["error"]["field"], field, "{body}: {}", r.json);
    }
}

/// The daily charge in the home's settings: shown, kept when left out,
/// removed with 0, and undone with the record of changes.
#[tokio::test]
async fn the_daily_charge_is_a_setting_of_the_home() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let patch = |body: Json| {
        let (c, sa) = (c.clone(), sa.clone());
        async move { call(&c, As::Cookie(&sa), None, "PATCH", "/system", Some(body), &[]).await }
    };
    let r =
        patch(json!({ "energy": { "price_per_kwh": 0.2, "currency": "EUR", "daily_charge": 0.45 } })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["energy"],
        json!({ "price_per_kwh": 0.2, "currency": "EUR", "daily_charge": 0.45 })
    );
    let r = patch(json!({ "energy": { "price_per_kwh": 0.22, "currency": "EUR" } })).await;
    assert_eq!(
        r.json["energy"]["daily_charge"], 0.45,
        "left out, it stays: {}",
        r.json
    );
    let r =
        patch(json!({ "energy": { "price_per_kwh": 0.22, "currency": "EUR", "daily_charge": 2_000_000 } }))
            .await;
    assert_eq!(r.json["error"]["field"], "/energy/daily_charge");
    let r = patch(json!({ "energy": { "price_per_kwh": 0.22, "currency": "EUR", "daily_charge": 0 } })).await;
    assert!(
        r.json["energy"].get("daily_charge").is_none(),
        "0 removes it: {}",
        r.json
    );
    assert_eq!(daily_charge(c), None);
    // The record of changes puts the charge back, and takes it away again.
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let id = r.json["entries"][0]["id"].as_str().unwrap_or_default().to_owned();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(daily_charge(c), Some(0.45));
    let r = call(c, As::Cookie(&sa), None, "GET", "/changes?limit=1", None, &[]).await;
    let id = r.json["entries"][0]["id"].as_str().unwrap_or_default().to_owned();
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        &format!("/changes/{id}/undo"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    assert_eq!(daily_charge(c), None, "a charge that was not there is 0");
}

/// A part's time on, counted as the core counts it: a reading now and
/// then, written with each batch (here: whenever the test takes it).
fn hours_on(steps: &[(&str, OnInput)], until: &str) -> Hours {
    let mut h = History::default();
    let mut rows = Vec::new();
    for (t, input) in steps {
        h.on_time(7, at(t), *input);
    }
    rows.extend(h.on_time_rows(7, at(until)));
    added(None, rows)
}

fn estimate(watts: f64, by_level: bool, hours: Hours, tz: &TimeZone, from: i64, to: i64) -> Json {
    let now = to + HOUR;
    answer(&Work {
        from,
        to,
        days: days_of(tz, from, to, now).unwrap(),
        pricing: pricing(tariffs::fixed(0.3, "EUR", Some(1.0)), tz),
        parts: vec![(
            Counted {
                device: "d_lamp".into(),
                part: "main".into(),
                value: Some(7),
                how: How::Estimate {
                    watts,
                    by_level,
                    off_watts: 0.0,
                },
                counts: None,
                since: 0,
                until_meter: None,
                ..plain()
            },
            hours,
        )],
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now,
        ..Default::default()
    })
}

/// A lamp on all day on the days the clocks change in London: 25 hours
/// in October, 23 in March, each one counted in that day.
#[test]
fn estimates_from_on_and_off_count_every_hour_of_a_day_the_clocks_change() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let q = |at: &str| EnergyQuery {
        period: Some("day".into()),
        at: Some(at.into()),
        ..Default::default()
    };
    for (noon, start, end, hours) in [
        (
            "2026-10-25T12:00:00Z",
            "2026-10-24T23:00:00Z",
            "2026-10-26T00:00:00Z",
            25.0,
        ),
        (
            "2026-03-29T12:00:00Z",
            "2026-03-29T00:00:00Z",
            "2026-03-29T23:00:00Z",
            23.0,
        ),
    ] {
        let p = bounds(&tz, &q(noon), at(noon), 1).unwrap();
        let (from, to) = (p.from, p.to);
        assert_eq!((from, to), (at(start), at(end)), "the day of {noon}");
        // On at midnight, the same said again at noon, off at the next midnight.
        let steps = [
            (start, OnInput::On(Some(true))),
            (noon, OnInput::On(Some(true))),
            (end, OnInput::On(Some(false))),
        ];
        let a = estimate(10.0, false, hours_on(&steps, end), &tz, from, to);
        assert!(
            close(wh(&a, "estimated_wh"), 10.0 * hours),
            "{hours} hours at 10 W: {a}"
        );
        assert_eq!(a["days"].as_array().map(Vec::len), Some(1), "{a}");
        assert!(close(wh(&a["days"][0], "estimated_wh"), 10.0 * hours), "{a}");
        assert!(close(wh(&a, "energy_cost"), 10.0 * hours / 1000.0 * 0.3), "{a}");
        assert_eq!(a["days_charged"], 1);
        // The day before and the day after have nothing of it.
        let before = estimate(10.0, false, hours_on(&steps, end), &tz, from - DAY, from);
        assert!(close(wh(&before, "estimated_wh"), 0.0), "{before}");
    }
}

/// A light counts at its brightness, a level said while it is off once it
/// is on; a state not known is not counted.
#[test]
fn a_light_counts_at_its_brightness() {
    let tz = TimeZone::utc();
    let steps = [
        ("2026-11-02T09:00:00Z", OnInput::Level(Some(40.0))),
        ("2026-11-02T10:00:00Z", OnInput::On(Some(true))),
        // Half an hour at 40 %, then half an hour at 80 %.
        ("2026-11-02T10:30:00Z", OnInput::Level(Some(80.0))),
        ("2026-11-02T11:00:00Z", OnInput::On(Some(false))),
        // Not known for an hour: not counted.
        ("2026-11-02T12:00:00Z", OnInput::On(None)),
        ("2026-11-02T13:00:00Z", OnInput::On(Some(true))),
        ("2026-11-02T13:15:00Z", OnInput::On(Some(false))),
    ];
    let hours = hours_on(&steps, "2026-11-02T14:00:00Z");
    assert_eq!(hours.len(), 2, "only the hours it was on have a row: {hours:?}");
    let (s, mean) = hours[&at("2026-11-02T10:00:00Z")];
    assert!(
        close(s, 1.0) && mean.is_some_and(|m| close(m, 60.0)),
        "{s} {mean:?}"
    );
    let (from, to) = (at("2026-11-02T01:00:00Z"), at("2026-11-03T01:00:00Z"));
    let a = estimate(20.0, true, hours.clone(), &tz, from, to);
    // 1 hour at 60 % of 20 W, and a quarter hour at 80 %.
    assert!(close(wh(&a, "estimated_wh"), 12.0 + 4.0), "{a}");
    let a = estimate(20.0, false, hours, &tz, from, to);
    assert!(close(wh(&a, "estimated_wh"), 20.0 + 5.0), "without dimming: {a}");
}

/// The part of an hour written for a backup and the rest written when the
/// hour ends are added together, and the clock jumping a year is not
/// counted.
#[test]
fn an_hour_written_in_two_parts_adds_up_and_a_jump_is_not_counted() {
    let mut h = History::default();
    let t0 = at("2026-11-02T10:00:00Z");
    h.on_time(7, t0, OnInput::On(Some(true)));
    // A backup at 09:20 writes the hour so far.
    let first = h.take(true, t0 + 20 * MINUTE);
    assert!(!first.is_empty());
    let rest = h.on_time_rows(7, t0 + HOUR);
    let stored = vec![StatRow {
        value_id: 7,
        start: t0,
        sum: Some(20.0 / 60.0),
        ..StatRow::default()
    }];
    let hours = added(Some(&stored), rest);
    assert!(close(hours[&t0].0, 1.0), "{hours:?}");
    // A year later, all at once: nothing of the year is counted.
    let mut h = History::default();
    h.on_time(7, t0, OnInput::On(Some(true)));
    let rows = h.on_time_rows(7, t0 + 365 * DAY);
    assert_eq!(rows.len(), 0, "{rows:?}");
}

/// Each hour priced at that hour's price, the home's price for an hour
/// with none; a fixed charge per day begun.
#[test]
fn an_hourly_price_and_the_home_price_for_hours_without_one() {
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-11-02T00:00:00Z"), at("2026-11-04T00:00:00Z"));
    let h0 = at("2026-11-02T10:00:00Z");
    let meter: Hours = [
        (h0, (1000.0, None)),
        (h0 + HOUR, (2000.0, None)),
        (h0 + DAY, (500.0, None)),
    ]
    .into();
    // The fixed price, or the device's with the fixed one as its fallback.
    let w = |hourly: Option<Hourly>, now: i64| Work {
        from,
        to,
        days: days_of(&tz, from, to, now).unwrap(),
        pricing: match hourly {
            None => pricing(tariffs::fixed(0.2, "EUR", Some(0.4)), &tz),
            Some(h) => pricing(tariffs::device("d_price", 0.2, "EUR", Some(0.4)), &tz).map(|mut p| {
                p.set_device("d_price".into(), Some(h));
                p
            }),
        },
        parts: vec![(
            Counted {
                device: "d_plug".into(),
                part: "main".into(),
                value: Some(3),
                how: How::Meter,
                counts: Some(("d_heater".into(), "main".into())),
                since: 0,
                until_meter: None,
                ..plain()
            },
            meter.clone(),
        )],
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now,
        ..Default::default()
    };
    // Fixed: 3.5 kWh at 0.2; the second day has begun.
    let a = answer(&w(None, at("2026-11-03T12:00:00Z")));
    assert!(
        close(wh(&a, "energy_cost"), 0.7) && close(wh(&a, "fixed_cost"), 0.8),
        "{a}"
    );
    assert_eq!(
        a["parts"][0]["counts"],
        json!({ "device": "d_heater", "part": "main" })
    );
    // The first day alone has begun: one charge.
    let a = answer(&w(None, at("2026-11-02T23:00:00Z")));
    assert_eq!(a["days_charged"], 1, "{a}");
    // Hourly: 1 kWh at 0.1, 2 kWh at 0.5, 0.5 kWh at the home's 0.2.
    let prices: BTreeMap<i64, f64> = [(h0, 0.1), (h0 + HOUR, 0.5)].into();
    let a = answer(&w(
        Some(Hourly {
            by: prices,
            carried: None,
        }),
        at("2026-11-03T12:00:00Z"),
    ));
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some("d_price"))
    );
    assert!(close(wh(&a, "energy_cost"), 0.1 + 1.0 + 0.1), "{a}");
    assert!(
        close(wh(&a["days"][0], "cost"), 1.1) && close(wh(&a["days"][1], "cost"), 0.1),
        "{a}"
    );
    assert!(close(wh(&a, "cost"), 1.2 + 0.8), "{a}");
    assert_eq!(a["fixed_price_hours"], 1, "the hour the device had no price: {a}");
}

/// A computer drawing 100 W when on and 3 W while off: on two hours of a
/// day that has run for six, the other four count 3 W each; nothing before
/// it was added, nothing after now.
#[test]
fn power_while_off_counts_the_hours_off_up_to_now() {
    let tz = TimeZone::named("UTC").unwrap();
    let from = at("2026-11-03T01:00:00Z");
    let to = from + DAY;
    let hours: Hours = [(from + 2 * HOUR, (1.0, None)), (from + 3 * HOUR, (1.0, None))].into();
    let w = |since: i64, now: i64| Work {
        from,
        to,
        days: days_of(&tz, from, to, now).unwrap(),
        pricing: None,
        parts: vec![(
            Counted {
                device: "d_pc".into(),
                part: "main".into(),
                value: Some(9),
                how: How::Estimate {
                    watts: 100.0,
                    by_level: false,
                    off_watts: 3.0,
                },
                counts: None,
                since,
                until_meter: None,
                ..plain()
            },
            hours.clone(),
        )],
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now,
        ..Default::default()
    };
    let a = answer(&w(0, from + 6 * HOUR));
    assert!(
        close(a["estimated_wh"].as_f64().unwrap(), 200.0 + 4.0 * 3.0),
        "{a}"
    );
    assert_eq!(a["parts"][0]["off_watts"], 3.0);
    // Added at 1:30: half of hour 1, none of hour 0.
    let a = answer(&w(from + HOUR + HOUR / 2, from + 6 * HOUR));
    assert!(
        close(a["estimated_wh"].as_f64().unwrap(), 200.0 + 2.5 * 3.0),
        "{a}"
    );
    // Half an hour into hour 5: half of it.
    let a = answer(&w(0, from + 5 * HOUR + HOUR / 2));
    assert!(
        close(a["estimated_wh"].as_f64().unwrap(), 200.0 + 3.5 * 3.0),
        "{a}"
    );
}

/// The share a colour light draws: white all of it, full green a third,
/// yellow two thirds; white again once its colour temperature is set after
/// its colour.
#[test]
fn a_colour_light_draws_by_its_colour() {
    use crate::model::ValueState;
    use homesm_base::Color;
    let mut m = Model::default();
    let key = |cap: &str, value: &str| {
        (
            "d_strip".to_owned(),
            "main".to_owned(),
            cap.to_owned(),
            value.to_owned(),
        )
    };
    let state = |data: Data, since: i64| ValueState {
        data,
        quality: Quality::Fresh,
        at: since,
        since,
    };
    assert!(close(colour_share(&m, "d_strip", "main"), 1.0));
    m.values.insert(
        key("color", "color").into(),
        state(Data::Color(Color::rgb(0, 255, 0)), 10),
    );
    assert!(close(colour_share(&m, "d_strip", "main"), 1.0 / 3.0));
    m.values.insert(
        key("color", "color").into(),
        state(Data::Color(Color::rgb(255, 255, 0)), 20),
    );
    assert!(close(colour_share(&m, "d_strip", "main"), 2.0 / 3.0));
    m.values.insert(
        key("color_temperature", "kelvin").into(),
        state(Data::Number(2700.0), 30),
    );
    assert!(close(colour_share(&m, "d_strip", "main"), 1.0));
    m.values.insert(
        key("color", "color").into(),
        state(Data::Color(Color::rgb(255, 255, 255)), 40),
    );
    assert!(close(colour_share(&m, "d_strip", "main"), 1.0));
}

/// A meter on the mains, the home's grid part, and a plug behind it: the
/// home's energy is what the mains meter counted, the plug a share of it,
/// and the rest everything else; one meter of a home at most, and only a
/// meter.
#[tokio::test]
async fn a_meter_of_the_whole_home_counts_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.25, "EUR", None);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device("lamp", "light", &["onoff"]),
        ],
        true,
    );
    let (mains, plug, lamp) = (id_of(c, "mains"), id_of(c, "plug"), id_of(c, "lamp"));
    let patch = |d: String, body: Json| {
        let (c, sa) = (c.clone(), sa.clone());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "PATCH",
                &format!("/devices/{d}"),
                Some(body),
                &[],
            )
            .await
        }
    };
    let whole = json!({ "parts": { "main": { "energy": { "role": "grid" } } } });
    let r = patch(lamp.clone(), whole.clone()).await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/energy/role",
        "only a part that counts electricity: {}",
        r.json
    );
    let r = patch(mains.clone(), whole.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["parts"][0]["energy"]["role"], "grid", "{}", r.json);
    // Several grid parts may be (three phases); the plug is a consumer again.
    let r = patch(plug.clone(), whole.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = patch(plug.clone(), json!({ "parts": { "main": { "energy": null } } })).await;
    assert!(r.json["parts"][0].get("energy").is_none(), "{}", r.json);
    let r = patch(mains.clone(), whole.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "set again on the same part: {}", r.json);

    let t = ["2026-10-13T10:30:00Z", "2026-10-13T12:30:00Z"];
    c.module_readings(
        MODULE,
        vec![
            reading("mains", "energy_meter", "imported", Data::Number(5000.0), t[0]),
            reading("plug", "energy_meter", "imported", Data::Number(200.0), t[0]),
        ],
    );
    // In between, the mains meter could not be reached for a while, and
    // the plug said its energy could not be had: each silence has a cause.
    let mains_is = |a: Availability| {
        proto::Device::new(
            "mains",
            vec![Identifier::new("zigbee_ieee", "mains")],
            a,
            vec![Part::new(
                "main",
                ["power_measurement", "energy_meter"]
                    .iter()
                    .map(|c| PartCapability::new(c))
                    .collect(),
            )],
        )
        .kind("energy_meter")
        .model("Test")
    };
    c.module_devices(MODULE, vec![mains_is(Availability::Offline)], false);
    c.module_devices(MODULE, vec![mains_is(Availability::Online)], false);
    c.module_readings(
        MODULE,
        vec![
            Reading::new("plug", "main", "energy_meter", "imported", Data::Null)
                .at(at("2026-10-13T11:15:00Z"))
                .quality(Quality::Unavailable),
        ],
    );
    c.module_readings(
        MODULE,
        vec![
            reading("mains", "energy_meter", "imported", Data::Number(6000.0), t[1]),
            reading("plug", "energy_meter", "imported", Data::Number(500.0), t[1]),
        ],
    );
    c.flush(true).await;
    let get = |q: &str| {
        let (c, sa, q) = (c.clone(), sa.clone(), q.to_owned());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "GET",
                &format!("/energy?{q}"),
                None,
                &[],
            )
            .await
        }
    };
    let r = get("period=day&at=2026-10-13T13:00:00Z").await;
    let d = &r.json;
    assert!(
        close(wh(d, "measured_wh"), 1000.0) && close(wh(d, "estimated_wh"), 0.0),
        "{d}"
    );
    assert!(close(wh(d, "energy_cost"), 0.25), "{d}");
    assert_eq!(d["grid"]["parts"][0]["device"], mains.as_str(), "{d}");
    assert!(close(wh(&d["grid"], "drawn_wh"), 1000.0), "{d}");
    assert!(close(wh(&d["home"], "wh"), 1000.0), "{d}");
    assert!(
        close(wh(&d["rest"], "wh"), 700.0) && close(wh(&d["rest"], "cost"), 0.175),
        "{d}"
    );
    assert!(d["rest"].get("reason").is_none(), "{d}");
    assert!(close(wh(&d["days"][0], "drawn_wh"), 1000.0), "{d}");
    let listed: Vec<&str> = d["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["device"].as_str())
        .collect();
    assert_eq!(
        listed,
        vec![plug.as_str()],
        "the mains meter is not a share of itself: {d}"
    );
    assert!(close(wh(&d["days"][0], "measured_wh"), 1000.0), "{d}");
    // The hour 10:00 had no reading: what the meters counted from 09:30
    // to 11:30 is spread over the two hours, each hour its share, and as
    // the silences had a cause, the answer says how many hours hold a
    // share (the mains meter's own).
    let r = get("from=2026-10-13T10:00:00Z&to=2026-10-13T13:00:00Z").await;
    let hours: Vec<f64> = r.json["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| wh(x, "measured_wh"))
        .collect();
    assert_eq!(hours, vec![250.0, 500.0, 250.0], "{}", r.json);
    assert_eq!(r.json["flags"], json!({ "spread": 3 }), "{}", r.json);
    assert!(close(wh(&r.json["rest"], "wh"), 700.0), "{}", r.json);
    let r = get(&format!(
        "from=2026-10-13T10:00:00Z&to=2026-10-13T13:00:00Z&device={plug}"
    ))
    .await;
    assert!(close(wh(&r.json, "measured_wh"), 300.0), "{}", r.json);
    assert_eq!(r.json["flags"], json!({ "spread": 3 }), "{}", r.json);
    // The series of the hours says so too.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={mains}&part=main&capability=energy_meter&value=imported&from=2026-10-13T10:00:00Z&to=2026-10-13T12:00:00Z&resolution=1h"
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(
        r.json["points"],
        json!([
            [at("2026-10-13T10:00:00Z"), 250.0, ["spread"]],
            [at("2026-10-13T11:00:00Z"), 500.0, ["spread"]],
            [at("2026-10-13T12:00:00Z"), 250.0, ["spread"]]
        ]),
        "{}",
        r.json
    );
    assert!(r.json.get("hourly_before").is_none(), "{}", r.json);
    // 5 minutes asked for further back than they are kept: hourly rows.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={mains}&part=main&capability=energy_meter&value=imported&from=2026-10-13T10:00:00Z&to=2026-10-13T12:00:00Z&resolution=5m"
        ),
        None,
        &[],
    )
    .await;
    assert!(r.json["hourly_before"].is_i64(), "{}", r.json);
    assert_eq!(r.json["points"].as_array().map(Vec::len), Some(3), "{}", r.json);

    // Asked for the mains meter alone, it is just a meter.
    let r = get(&format!("period=day&at=2026-10-13T13:00:00Z&device={mains}")).await;
    assert!(
        r.json.get("grid").is_none() && close(wh(&r.json, "measured_wh"), 1000.0),
        "{}",
        r.json
    );

    // No longer the home's grid part: counted with the plug again.
    let r = patch(mains.clone(), json!({ "parts": { "main": { "energy": null } } })).await;
    assert!(r.json["parts"][0].get("energy").is_none(), "{}", r.json);
    let r = get("period=day&at=2026-10-13T13:00:00Z").await;
    assert!(
        close(wh(&r.json, "measured_wh"), 1300.0) && r.json.get("rest").is_none(),
        "{}",
        r.json
    );
}

/// A gap is a silence with a cause: a plug that stays online and reports
/// on change has its step spread over its quiet hours with no flag; the
/// same plug offline for an hour in between has them flagged.
#[tokio::test]
async fn a_gap_is_flagged_only_when_its_silence_had_a_cause() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let plug_is = |id: &str, a: Availability| {
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            a,
            vec![Part::new(
                "main",
                ["onoff", "power_measurement", "energy_meter"]
                    .iter()
                    .map(|c| PartCapability::new(c))
                    .collect(),
            )],
        )
        .kind("plug")
        .model("Test")
    };
    c.module_devices(
        MODULE,
        vec![
            plug_is("online", Availability::Online),
            plug_is("offline", Availability::Online),
        ],
        true,
    );
    let t0 = at("2026-10-13T10:30:00Z");
    let energy =
        |id: &str, x: f64, t: i64| reading_of(id, "main", "energy_meter", "imported", Data::Number(x), t);
    c.module_readings(
        MODULE,
        vec![energy("online", 100.0, t0), energy("offline", 100.0, t0)],
    );
    c.module_devices(MODULE, vec![plug_is("offline", Availability::Offline)], false);
    c.module_devices(MODULE, vec![plug_is("offline", Availability::Online)], false);
    c.module_readings(
        MODULE,
        vec![
            energy("online", 400.0, t0 + 3 * HOUR),
            energy("offline", 400.0, t0 + 3 * HOUR),
        ],
    );
    c.flush(true).await;
    let q = period(t0 - 30 * MINUTE, t0 + 3 * HOUR);
    for (id, flags) in [("online", json!(null)), ("offline", json!({ "spread": 4 }))] {
        let d = id_of(c, id);
        let a = energy_of(c, &sa, &format!("{q}&device={d}")).await;
        assert!(close(wh(&a, "measured_wh"), 300.0), "{id}: {a}");
        let hours: Vec<f64> = a["hours"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| wh(x, "measured_wh"))
            .collect();
        assert_eq!(hours, [50.0, 100.0, 100.0, 50.0], "{id}: {a}");
        assert_eq!(a.get("flags").cloned().unwrap_or(json!(null)), flags, "{id}: {a}");
    }
}

/// A module whose connection is lost for hours (it stopped, it is being
/// updated) and that, back, lists its plug online and sends the plug's last
/// reading again at its own time: nothing was heard from the plug in
/// between, so the silence had a cause and its hours are flagged; the
/// reading sent again does not end it.
#[tokio::test]
async fn a_module_away_for_hours_is_a_cause_of_its_devices_silence() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let plug = proto::Device::new(
        "plug",
        vec![Identifier::new("zigbee_ieee", "plug")],
        Availability::Online,
        vec![Part::new(
            "main",
            ["onoff", "power_measurement", "energy_meter"]
                .iter()
                .map(|c| PartCapability::new(c))
                .collect(),
        )],
    )
    .kind("plug")
    .model("Test");
    c.module_devices(MODULE, vec![plug.clone()], true);
    let t0 = at("2026-10-13T10:30:00Z");
    let energy = |x: f64, t: i64| reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), t);
    c.module_readings(MODULE, vec![energy(100.0, t0)]);
    c.module_disconnected(MODULE);
    c.module_devices(MODULE, vec![plug], true);
    c.module_readings(MODULE, vec![energy(100.0, t0)]);
    c.module_readings(MODULE, vec![energy(400.0, t0 + 3 * HOUR)]);
    c.flush(true).await;
    let d = id_of(c, "plug");
    let a = energy_of(
        c,
        &sa,
        &format!("{}&device={d}", period(t0 - 30 * MINUTE, t0 + 3 * HOUR)),
    )
    .await;
    assert!(close(wh(&a, "measured_wh"), 300.0), "{a}");
    assert_eq!(a["flags"], json!({ "spread": 4 }), "{a}");
}

/// A cause of a silence holds until its last moment: a value not to be had
/// until a reading of that moment, a plug offline until it is online again,
/// a module's devices until its inventory lists them online with its
/// connection again. A reading the module had while its connection was
/// lost, sent on its return, leaves the cause for the silence after it,
/// whose hours are flagged too.
#[tokio::test]
async fn a_cause_holds_until_the_device_or_its_module_is_back() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let plug_is = |a: Availability| {
        proto::Device::new(
            "plug",
            vec![Identifier::new("zigbee_ieee", "plug")],
            a,
            vec![Part::new(
                "main",
                ["onoff", "power_measurement", "energy_meter"]
                    .iter()
                    .map(|c| PartCapability::new(c))
                    .collect(),
            )],
        )
        .kind("plug")
        .model("Test")
    };
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], true);
    let now = homesm_base::time::now_ms();
    let t0 = now - now.rem_euclid(HOUR) - 6 * HOUR + 30 * MINUTE;
    let energy = |x: f64, t: i64| reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), t);
    c.module_readings(MODULE, vec![energy(100.0, t0)]);
    let d = id_of(c, "plug");
    let key = (
        d.clone(),
        "main".to_owned(),
        "energy_meter".to_owned(),
        "imported".to_owned(),
    );
    let vid = lock(&c.model).value_ids[&key];
    let cause = || lock(&c.history).cause_of(vid);
    assert_eq!(cause(), None);
    c.module_readings(
        MODULE,
        vec![
            Reading::new("plug", "main", "energy_meter", "imported", Data::Null)
                .at(t0 + 10 * MINUTE)
                .quality(Quality::Unavailable),
        ],
    );
    assert_eq!(cause(), Some(t0 + 10 * MINUTE));
    c.module_devices(MODULE, vec![plug_is(Availability::Offline)], false);
    assert_eq!(cause(), Some(i64::MAX));
    let online = homesm_base::time::now_ms();
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], false);
    // Back from a minute before the core is told, the reading it came back
    // with stamped a little before.
    let back = |from: i64| {
        from - crate::history::BACK_SLACK..=homesm_base::time::now_ms() - crate::history::BACK_SLACK
    };
    let until = cause().unwrap();
    assert!(back(online).contains(&until), "{until}");
    c.module_disconnected(MODULE);
    assert_eq!(cause(), Some(i64::MAX));
    let connected = homesm_base::time::now_ms();
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], true);
    let until = cause().unwrap();
    assert!(back(connected).contains(&until), "{until}");
    // The reading of two hours later, had while the connection was lost:
    // the cause holds after it.
    c.module_readings(MODULE, vec![energy(150.0, t0 + 2 * HOUR)]);
    assert_eq!(cause(), Some(until));
    c.module_readings(MODULE, vec![energy(400.0, t0 + 5 * HOUR)]);
    c.flush(true).await;
    let q = period(t0 - 30 * MINUTE, t0 + 5 * HOUR + 30 * MINUTE);
    let a = energy_of(c, &sa, &format!("{q}&device={d}")).await;
    assert!(close(wh(&a, "measured_wh"), 300.0), "{a}");
    assert_eq!(a["flags"], json!({ "spread": 6 }), "{a}");
}

/// The reading a plug comes back with, stamped as its module hears it and
/// sent before the module says the plug is online, ends the cause: the
/// silence after it has none. A reading the module had long before leaves
/// it.
#[tokio::test]
async fn the_reading_a_plug_comes_back_with_ends_the_cause() {
    let h = home().await;
    let c = &h.core;
    let plug_is = |a: Availability| {
        proto::Device::new(
            "plug",
            vec![Identifier::new("zigbee_ieee", "plug")],
            a,
            vec![Part::new(
                "main",
                ["onoff", "power_measurement", "energy_meter"]
                    .iter()
                    .map(|c| PartCapability::new(c))
                    .collect(),
            )],
        )
        .kind("plug")
        .model("Test")
    };
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], true);
    let now = homesm_base::time::now_ms();
    let energy = |x: f64, t: i64| reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), t);
    c.module_readings(MODULE, vec![energy(100.0, now - 3 * HOUR)]);
    let key = (
        id_of(c, "plug"),
        "main".to_owned(),
        "energy_meter".to_owned(),
        "imported".to_owned(),
    );
    let vid = lock(&c.model).value_ids[&key];
    let cause = || lock(&c.history).cause_of(vid);
    c.module_devices(MODULE, vec![plug_is(Availability::Offline)], false);
    assert_eq!(cause(), Some(i64::MAX));
    c.module_readings(MODULE, vec![energy(110.0, now - 10 * MINUTE)]);
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], false);
    assert!(
        cause().is_some_and(|t| t > now - 10 * MINUTE && t < i64::MAX),
        "{:?}",
        cause()
    );
    c.module_devices(MODULE, vec![plug_is(Availability::Offline)], false);
    c.module_readings(MODULE, vec![energy(120.0, homesm_base::time::now_ms())]);
    c.module_devices(MODULE, vec![plug_is(Availability::Online)], false);
    assert_eq!(cause(), None);
}

/// A DSMR 4 meter's gas reading stamped on the clock hour, its own time,
/// and delivered 4 minutes later, after the grid's registers went out at
/// the hour, as the P1 module sends them
/// (`homesm-p1`, `a_dsmr_4_gas_reading_goes_out_at_the_hour_it_is_stamped`):
/// the meter's level at 18:00 is the use up to 18:00, so the 311 L it adds
/// count in the hour from 17:00, which it closes; nothing in the hour from
/// 18:00, and no reading dropped as older.
#[tokio::test]
async fn a_dsmr_4_gas_reading_late_on_the_wire_counts_in_the_hour_it_closes() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = proto::Device::new(
        "p1",
        vec![Identifier::new("serial", "E0000000000000000")],
        Availability::Online,
        vec![
            Part::new(
                "grid",
                vec![
                    PartCapability::new("energy_meter").with_values(&["exported"]),
                    PartCapability::new("power_measurement"),
                ],
            ),
            Part::new("gas", vec![PartCapability::new("gas_meter")]).kind("gas_meter".to_owned()),
        ],
    )
    .kind("power_meter")
    .model("Test");
    c.module_devices(MODULE, vec![meter], true);
    let p1 = id_of(c, "p1");
    let t = |s: &str| at(&format!("2015-01-17T{s}Z"));
    let power = |at: i64| {
        reading_of(
            "p1",
            "grid",
            "power_measurement",
            "power",
            Data::Number(333.0),
            at,
        )
    };
    let drawn = |at: i64| {
        reading_of(
            "p1",
            "grid",
            "energy_meter",
            "imported",
            Data::Number(1_514_050.0),
            at,
        )
    };
    let gas = |x: f64, at: i64| reading_of("p1", "gas", "gas_meter", "volume", Data::Number(x), at);
    // 17:59:16: the registers, and the gas read at 17:00; 18:00:06: the
    // registers again with the hour's first telegram; 18:04:06: the gas
    // read at 18:00 comes.
    for batch in [
        vec![
            power(t("17:59:16")),
            drawn(t("17:59:16")),
            gas(473_789.0, t("17:00:00")),
        ],
        vec![power(t("18:00:06")), drawn(t("18:00:06"))],
        vec![power(t("18:04:06")), gas(474_100.0, t("18:00:00"))],
        vec![power(t("18:05:06"))],
    ] {
        c.module_readings(MODULE, batch);
    }
    c.flush(true).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={p1}&part=gas&capability=gas_meter&value=volume&from=2015-01-17T18:00:00Z&to=2015-01-17T19:59:59Z&resolution=1h"
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["points"], json!([[t("17:00:00"), 311.0]]), "{}", r.json);
}

/// The InfluxDB export's hourly job against the 1-hour view, as
/// `homesm-influx` runs it (`series_hours`, `read_from`): a total read from
/// the newest hour written with a row (`known`), at most 7 days before the
/// job's first hour, to its end; each point before the end written over the
/// one before it (`db`); the newest hour with a row after it.
async fn export_job(
    c: &Arc<Core>,
    sa: &str,
    plug: &str,
    db: &mut BTreeMap<i64, f64>,
    known: Option<i64>,
    (from, to): (i64, i64),
) -> Option<i64> {
    let start = known.map_or(from - 7 * DAY, |k| k.clamp(from - 7 * DAY, from));
    let points = hourly_points(c, sa, plug, start, to).await;
    let mut seen = known;
    for (t, x) in points.into_iter().filter(|p| p.0 < to) {
        db.insert(t, x);
        seen = Some(t);
    }
    seen
}

/// A plug's hours from `from` to `to` as the 1-hour view gives them.
async fn hourly_points(c: &Arc<Core>, sa: &str, plug: &str, from: i64, to: i64) -> BTreeMap<i64, f64> {
    let r = call(
        c,
        As::Cookie(sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={plug}&part=main&capability=energy_meter&value=imported&{}&resolution=1h",
            period(from, to)
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["points"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p[0].as_i64()?, p[1].as_f64()?)))
        .collect()
}

/// The 1-hour view holds the hours that ended and wait for the next
/// batch, as `GET /energy` does: a plug reads 1,000 Wh at 08:00 and
/// 1,050 Wh at 08:50, then nothing until a reading stamped 13:59
/// (1,500 Wh) comes at 14:01:30, whose energy is spread over the hours
/// from 08:00; the export's job runs at 14:02, before the batch at
/// 14:02:20. The job reads the hours from 08:00 with their shares, not
/// the running hour from 13:00 alone, so it never writes a newer hour
/// without those before it, and InfluxDB ends with what the core holds.
#[tokio::test]
async fn the_hourly_view_holds_the_hours_waiting_for_the_batch() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("plug", "plug", &["energy_meter"])], true);
    let plug = id_of(c, "plug");
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    let hour = |i: i64| t("00:00:00") + i * HOUR;
    let energy =
        |x: f64, at: i64| reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), at);
    c.module_readings(MODULE, vec![energy(1000.0, t("08:00:00"))]);
    c.module_readings(MODULE, vec![energy(1050.0, t("08:50:00"))]);
    c.flush(false).await;
    // The jobs at 09:02 to 13:02.
    let mut db = BTreeMap::new();
    let mut known = None;
    for i in 8..13 {
        known = export_job(c, &sa, &plug, &mut db, known, (hour(i), hour(i + 1))).await;
    }
    // 14:01:30: the reading stamped 13:59; 14:02: the job; 14:02:20: the
    // batch; 15:02: the next job.
    c.module_readings(MODULE, vec![energy(1500.0, t("13:59:00"))]);
    known = export_job(c, &sa, &plug, &mut db, known, (hour(13), hour(14))).await;
    assert_eq!(
        db.keys().copied().filter(|k| *k >= hour(8)).collect::<Vec<_>>(),
        (8..14).map(hour).collect::<Vec<_>>(),
        "the 14:02 job: {db:?}"
    );
    c.flush(false).await;
    export_job(c, &sa, &plug, &mut db, known, (hour(14), hour(15))).await;
    let core = hourly_points(c, &sa, &plug, hour(0), hour(15)).await;
    assert_eq!(db, core);
    assert!(close(core.values().sum(), 500.0), "{core:?}");
}

/// The 5-minute view asked further back than 5-minute rows are kept gives
/// the hourly rows there, and what is not written yet of those hours in
/// place of them, never 5-minute rows beside them: a plug reads 1,000 Wh
/// at 10:05 and 1,100 Wh at 10:20 on a day more than 10 days ago, a
/// backup stores the hour from 10:00 with 100 Wh, then 1,400 Wh at 10:40:
/// the view has the hour from 10:00 with 400 Wh alone.
#[tokio::test]
async fn the_five_minute_view_before_its_rows_are_kept_holds_the_hours_not_written() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("plug", "plug", &["energy_meter"])], true);
    let plug = id_of(c, "plug");
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    let energy =
        |x: f64, at: i64| reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), at);
    c.module_readings(MODULE, vec![energy(1000.0, t("10:05:00"))]);
    c.module_readings(MODULE, vec![energy(1100.0, t("10:20:00"))]);
    c.flush(true).await;
    c.module_readings(MODULE, vec![energy(1400.0, t("10:40:00"))]);
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={plug}&part=main&capability=energy_meter&value=imported&{}&resolution=5m",
            period(t("10:00:00"), t("11:00:00"))
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json["hourly_before"].is_i64(), "{}", r.json);
    assert_eq!(r.json["points"], json!([[t("10:00:00"), 400.0]]), "{}", r.json);
}

/// A plug whose hours 10:00 (0 Wh) and 11:00 (100 Wh) wait for the
/// next batch while 12:00 (200 Wh) runs: readings of 1,000 Wh at
/// 10:10, 1,100 Wh at 11:10 and 1,300 Wh at 12:10.
async fn plug_with_hours_waiting(c: &Arc<Core>) -> (String, String) {
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![device("plug", "plug", &["energy_meter"])], true);
    let plug = id_of(c, "plug");
    for (x, s) in [(1000.0, "10:10:00"), (1100.0, "11:10:00"), (1300.0, "12:10:00")] {
        let t = at(&format!("2026-11-02T{s}Z"));
        c.module_readings(
            MODULE,
            vec![reading_of(
                "plug",
                "main",
                "energy_meter",
                "imported",
                Data::Number(x),
                t,
            )],
        );
    }
    (sa, plug)
}

/// `GET /energy` asked while the batch is taken and written: its
/// read waits on the database thread, the batch is taken from the history
/// meanwhile and written after the read. The answer has every hour once, as
/// before and after.
#[tokio::test]
async fn energy_asked_while_the_batch_is_written_counts_every_hour_once() {
    let h = home().await;
    let c = &h.core;
    let (sa, plug) = plug_with_hours_waiting(c).await;
    let q = format!("device={plug}&period=day&at=2026-11-02T13:00:00Z");
    assert!(close(wh(&energy_of(c, &sa, &q).await, "measured_wh"), 300.0));
    let (release, held) = hold_db(c).await;
    let (c2, sa2, q2) = (c.clone(), sa.clone(), q.clone());
    let asked = tokio::spawn(async move { energy_of(&c2, &sa2, &q2).await });
    settle().await;
    let c3 = c.clone();
    let flush = tokio::spawn(async move { c3.flush(false).await });
    settle().await;
    release.send(()).unwrap();
    let during = asked.await.unwrap();
    flush.await.unwrap();
    held.await.unwrap();
    assert!(close(wh(&during, "measured_wh"), 300.0), "{during}");
    assert!(close(wh(&energy_of(c, &sa, &q).await, "measured_wh"), 300.0));
}

/// The 1-hour view read while the batch fails to be written: the
/// batch is taken, the view is asked, and the write fails (the disk is
/// full). The hours the batch did not write are put back before the view
/// reads, so it has them all, and the batch writes them later.
#[tokio::test]
async fn the_hourly_view_read_while_a_write_fails_keeps_the_hours_not_written() {
    let h = home().await;
    let c = &h.core;
    let (sa, plug) = plug_with_hours_waiting(c).await;
    let hour = |s: &str| at(&format!("2026-11-02T{s}:00:00Z"));
    let all = BTreeMap::from([(hour("10"), 0.0), (hour("11"), 100.0), (hour("12"), 200.0)]);
    let fail = |on: bool| {
        let sql = if on {
            "CREATE TEMP TRIGGER no_hour BEFORE INSERT ON stat_hour BEGIN SELECT RAISE(ABORT, 'full'); END;"
        } else {
            "DROP TRIGGER temp.no_hour;"
        };
        c.db.call(move |dbs| dbs.stats.execute_batch(sql).map_err(|e| e.to_string()))
    };
    fail(true).await.unwrap();
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    let (c3, sa3, plug3) = (c.clone(), sa.clone(), plug.clone());
    let view = tokio::spawn(async move { hourly_points(&c3, &sa3, &plug3, hour("10"), hour("13")).await });
    settle().await;
    release.send(()).unwrap();
    let during = view.await.unwrap();
    flush.await.unwrap();
    held.await.unwrap();
    assert_eq!(during, all);
    fail(false).await.unwrap();
    c.flush(false).await;
    assert_eq!(hourly_points(c, &sa, &plug, hour("10"), hour("13")).await, all);
}

/// A plug that counts energy and switches: readings of 1,000 Wh at 10:10
/// and 1,100 Wh at 10:20, and on at 10:15 and off at 10:25, none written
/// yet.
async fn plug_with_readings_waiting(c: &Arc<Core>) -> (String, String) {
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("plug", "plug", &["energy_meter", "onoff"])],
        true,
    );
    let plug = id_of(c, "plug");
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    for (cap, value, data, s) in [
        ("energy_meter", "imported", Data::Number(1000.0), "10:10:00"),
        ("onoff", "on", Data::Bool(true), "10:15:00"),
        ("energy_meter", "imported", Data::Number(1100.0), "10:20:00"),
        ("onoff", "on", Data::Bool(false), "10:25:00"),
    ] {
        c.module_readings(MODULE, vec![reading_of("plug", "main", cap, value, data, t(s))]);
    }
    (sa, plug)
}

/// The plug's energy (`switch` false) or its switch, from 10:00 to 11:00,
/// as the raw series of `GET /history/samples` gives them.
async fn raw_points(c: Arc<Core>, sa: String, plug: String, switch: bool) -> Json {
    let (cap, value) = if switch {
        ("onoff", "on")
    } else {
        ("energy_meter", "imported")
    };
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={plug}&part=main&capability={cap}&value={value}&from=2026-11-02T10:00:00Z&to=2026-11-02T11:00:00Z&resolution=raw"
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json["points"].clone()
}

/// The plug's two raw series, each asked on a task of its own, so that
/// each waits on the database thread in the order asked.
async fn ask_raw(c: &Arc<Core>, sa: &str, plug: &str) -> [tokio::task::JoinHandle<Json>; 2] {
    let ask = |switch: bool| tokio::spawn(raw_points(c.clone(), sa.to_owned(), plug.to_owned(), switch));
    let asked = [ask(false), ask(true)];
    settle().await;
    asked
}

/// Each reading of the plug and each change of its switch, once.
fn each_once() -> [Json; 2] {
    let t = |s: &str| at(&format!("2026-11-02T{s}Z"));
    [
        json!([[t("10:10:00"), 1000.0], [t("10:20:00"), 1100.0]]),
        json!([[t("10:15:00"), true], [t("10:25:00"), false]]),
    ]
}

async fn answers(asked: [tokio::task::JoinHandle<Json>; 2]) -> [Json; 2] {
    let [a, b] = asked;
    [a.await.unwrap(), b.await.unwrap()]
}

/// The plug's raw series read now.
async fn raw_now(c: &Arc<Core>, sa: &str, plug: &str) -> [Json; 2] {
    answers(ask_raw(c, sa, plug).await).await
}

/// Raw series read queued on the database thread across a batch of the
/// history: those asked before the batch is taken read before its write,
/// those asked after it read after the write, and each has every reading
/// and every change of state once, as the series before and after.
#[tokio::test]
async fn a_raw_series_read_queued_across_a_flush_has_each_reading_once() {
    let h = home().await;
    let c = &h.core;
    let (sa, plug) = plug_with_readings_waiting(c).await;
    assert_eq!(raw_now(c, &sa, &plug).await, each_once());
    let (release, held) = hold_db(c).await;
    let before = ask_raw(c, &sa, &plug).await;
    assert_eq!(c.db.waiting(), 2, "the reads asked before the batch wait");
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    assert_eq!(c.db.waiting(), 3, "the batch is taken and waits behind them");
    let after = ask_raw(c, &sa, &plug).await;
    assert_eq!(c.db.waiting(), 5, "the reads asked after it wait behind it");
    release.send(()).unwrap();
    assert_eq!(answers(before).await, each_once());
    assert_eq!(answers(after).await, each_once());
    flush.await.unwrap();
    held.await.unwrap();
    assert_eq!(raw_now(c, &sa, &plug).await, each_once());
}

/// Raw series read queued across the batch whose write fails (the
/// disk is full): the batch is taken, the series are asked and wait on the
/// database thread behind the write, and what the write did not keep is
/// put back before they read, so each has every reading and every change
/// of state once; the next batch writes them.
#[tokio::test]
async fn a_raw_series_read_queued_across_a_failing_flush_has_each_reading_once() {
    let h = home().await;
    let c = &h.core;
    let (sa, plug) = plug_with_readings_waiting(c).await;
    assert_eq!(raw_now(c, &sa, &plug).await, each_once());
    let week = at("2026-11-02T10:00:00Z");
    let fail = |on: bool| {
        let sql = if on {
            "CREATE TEMP TRIGGER no_sample BEFORE INSERT ON sample BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TEMP TRIGGER no_state BEFORE INSERT ON state_change BEGIN SELECT RAISE(ABORT, 'full'); END;"
        } else {
            "DROP TRIGGER temp.no_sample; DROP TRIGGER temp.no_state;"
        };
        c.db.call(move |dbs| dbs.history(week)?.execute_batch(sql).map_err(|e| e.to_string()))
    };
    fail(true).await.unwrap();
    let (release, held) = hold_db(c).await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    settle().await;
    let read = ask_raw(c, &sa, &plug).await;
    assert_eq!(c.db.waiting(), 3, "the reads wait behind the write");
    release.send(()).unwrap();
    assert_eq!(answers(read).await, each_once());
    flush.await.unwrap();
    held.await.unwrap();
    fail(false).await.unwrap();
    c.flush(false).await;
    assert_eq!(raw_now(c, &sa, &plug).await, each_once());
}

/// A short period has each of its hours, as the days count them; the hours
/// still to come are left out, and a longer period has none.
#[test]
fn a_short_period_has_its_hours() {
    let tz = TimeZone::utc();
    let steps = [
        ("2026-11-02T10:00:00Z", OnInput::On(Some(true))),
        ("2026-11-02T11:30:00Z", OnInput::On(Some(false))),
    ];
    let hours = hours_on(&steps, "2026-11-02T14:00:00Z");
    let (from, to) = (at("2026-11-01T14:00:00Z"), at("2026-11-02T14:00:00Z"));
    let a = estimate(20.0, false, hours.clone(), &tz, from, to);
    let list = a["hours"].as_array().expect("hours");
    assert_eq!(list.len(), 24, "{a}");
    assert_eq!(list[0]["start"], "2026-11-01T14:00:00.000Z");
    assert_eq!(list[20]["start"], "2026-11-02T10:00:00.000Z");
    assert!(close(wh(&list[20], "estimated_wh"), 20.0), "{a}");
    assert!(close(wh(&list[21], "estimated_wh"), 10.0), "{a}");
    let sum: f64 = list.iter().map(|h| wh(h, "estimated_wh")).sum();
    assert!(close(sum, wh(&a, "estimated_wh")), "{a}");
    // Asked for a period that runs on: only the hours that have begun.
    let mut w = Work {
        from,
        to: from + 48 * HOUR,
        days: days_of(&tz, from, from + 48 * HOUR, to).unwrap(),
        pricing: None,
        parts: Vec::new(),
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now: to - 1,
        ..Default::default()
    };
    assert_eq!(answer(&w)["hours"].as_array().map(Vec::len), Some(24));
    w.to = from + 49 * HOUR;
    assert!(answer(&w).get("hours").is_none());
}

/// The flags of the hours counted: how many hours of the period have each,
/// an hour once however many parts have it, and with a whole-home meter
/// its own alone; none at all leaves the field out.
#[test]
fn flags_count_the_hours_of_the_parts_counted() {
    use crate::history::flag;
    let tz = TimeZone::utc();
    let from = at("2026-11-02T01:00:00Z");
    let to = from + DAY;
    let h0 = from + 10 * HOUR;
    let meter = |device: &str, whole: bool| Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(1),
        how: How::Meter,
        counts: None,
        since: 0,
        until_meter: None,
        role: if whole { Role::Grid } else { Role::Consumer },
        ..plain()
    };
    let w = |whole: bool, flags: Vec<BTreeMap<i64, u32>>| Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing: None,
        parts: vec![
            (meter("d_a", false), [(h0, (100.0, None))].into()),
            (meter("d_b", whole), [(h0, (300.0, None))].into()),
        ],
        flags,
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now: to,
        ..Default::default()
    };
    let flags = vec![
        [
            (h0, flag::SPREAD),
            (h0 + HOUR, flag::SPREAD | flag::NOISE),
            (to, flag::GAP),
        ]
        .into(),
        [(h0, flag::SPREAD | flag::RESET)].into(),
    ];
    let a = answer(&w(false, flags.clone()));
    assert_eq!(a["flags"], json!({ "spread": 2, "noise": 1, "reset": 1 }), "{a}");
    let a = answer(&w(true, flags));
    assert_eq!(
        a["flags"],
        json!({ "spread": 1, "reset": 1 }),
        "the mains meter's own: {a}"
    );
    let a = answer(&w(false, Vec::new()));
    assert!(a.get("flags").is_none(), "{a}");
}

/// Energy from power counts the mean power between two readings, and
/// nothing across a silence of more than an hour: the hour the power comes
/// back in is marked `no_power`, and counting goes on after it.
#[tokio::test]
async fn energy_from_power_counts_nothing_across_a_silence() {
    use crate::history::flag;
    let h = home().await;
    let c = &h.core;
    let id = heater_helper(c, at("2026-11-02T08:00:00Z")).await;
    let key = (
        id.clone(),
        "main".to_owned(),
        "energy_meter".to_owned(),
        "imported".to_owned(),
    );
    let power = |w: f64, t: &str| reading("heater", "power_measurement", "power", Data::Number(w), t);
    let total = || lock(&c.model).values.get(&key).and_then(|v| v.data.as_f64());
    c.module_readings(MODULE, vec![power(1000.0, "2026-11-02T09:00:00Z")]);
    c.module_readings(MODULE, vec![power(1000.0, "2026-11-02T09:30:00Z")]);
    assert_eq!(total(), Some(500.0), "half an hour at 1 kW");
    let vid = lock(&c.model).value_ids.get(&key).copied().unwrap();
    // Two hours without a reading of the power: nothing for them.
    c.module_readings(MODULE, vec![power(1000.0, "2026-11-02T11:30:00Z")]);
    assert_eq!(total(), Some(500.0));
    let r = lock(&c.history).running_stats(vid, true).unwrap();
    assert_eq!(
        (r.start, r.flags),
        (at("2026-11-02T11:00:00Z"), flag::NO_POWER),
        "{r:?}"
    );
    assert_eq!(crate::history::flag_words(r.flags), vec!["no_power"]);
    c.module_readings(MODULE, vec![power(1000.0, "2026-11-02T11:36:00Z")]);
    assert_eq!(total(), Some(600.0), "and on from there");
}

/// Energy from power read often at a low power counts it: what a step adds
/// below the total's 0.1 Wh is carried to the next step, never rounded
/// away, so a TV at 80 W read every second counts its 13.3 Wh in 10
/// minutes and 15 W read every 10 s its 2.5 Wh.
#[tokio::test]
async fn energy_from_power_counts_a_low_power_read_often() {
    for (watts, every) in [(80.0, 1_000), (15.0, 10_000)] {
        let h = home().await;
        let c = &h.core;
        let id = heater_helper(c, at("2026-11-02T08:00:00Z")).await;
        let key = (
            id.clone(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            "imported".to_owned(),
        );
        let total = || lock(&c.model).values.get(&key).and_then(|v| v.data.as_f64());
        let t0 = at("2026-11-02T09:00:00Z");
        let mut t = t0;
        while t <= t0 + 10 * MINUTE {
            let r = Reading::new(
                "heater",
                "main",
                "power_measurement",
                "power",
                Data::Number(watts),
            )
            .at(t)
            .quality(Quality::Fresh);
            c.module_readings(MODULE, vec![r]);
            t += every;
        }
        let want = watts / 6.0;
        let got = total().unwrap_or(0.0);
        assert!(
            (got - want).abs() <= 0.05 + 1e-9,
            "{watts} W every {every} ms: {got} Wh, not {want}"
        );
    }
}

/// An energy-from-power helper counting the power of `heater`, made at
/// `made`: its total's first reading, 0, is put there, so that the readings
/// of the test's morning come after it. Its id.
async fn heater_helper(c: &Arc<Core>, made: i64) -> String {
    c.module_devices(
        MODULE,
        vec![device("heater", "heater", &["onoff", "power_measurement"])],
        true,
    );
    let heater = id_of(c, "heater");
    let id = crate::helpers::add(
        c,
        "p_home",
        "Heater energy",
        None,
        crate::helpers::Settings {
            kind: "energy".into(),
            inputs: Some(vec![crate::helpers::Input {
                device: heater,
                part: "main".into(),
                capability: "power_measurement".into(),
                value: "power".into(),
            }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    made_at(c, &id, made);
    id
}

/// An energy-from-power helper's total's first reading, 0, put at `made`,
/// so that the readings of a test's past come after it and are not dropped
/// as older than its running period.
fn made_at(c: &Arc<Core>, id: &str, made: i64) {
    for way in ["imported", "exported"] {
        let key = (
            id.to_owned(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            way.to_owned(),
        );
        let vid = {
            let mut m = lock(&c.model);
            let Some(v) = m.values.get_mut(&key) else { continue };
            (v.at, v.since) = (made, made);
            m.value_ids[&key]
        };
        lock(&c.history).drop_running(vid);
    }
}

/// An energy-from-power helper standing idle reads its total again, as it
/// was, at least every 5 minutes while its power is read, and each total at
/// the time of the power it was counted from: the hours the heater was off
/// hold nothing, no hour holds a gap's share, and what it used after counts
/// in the hour it was used.
#[tokio::test]
async fn an_idle_helper_counts_its_energy_in_the_hour_it_was_used() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let id = heater_helper(c, at("2026-11-02T08:00:00Z")).await;
    let power = |w: f64, t: i64| {
        Reading::new("heater", "main", "power_measurement", "power", Data::Number(w))
            .at(t)
            .quality(Quality::Fresh)
    };
    let h8 = at("2026-11-02T09:00:00Z");
    // At 1 kW at 07:30, then off, its power read every minute; on again at
    // 14:00:30.
    c.module_readings(MODULE, vec![power(1000.0, h8 - 30 * MINUTE)]);
    let mut t = h8 - 29 * MINUTE;
    while t <= h8 + 6 * HOUR {
        c.module_readings(MODULE, vec![power(0.0, t)]);
        t += MINUTE;
    }
    c.module_readings(MODULE, vec![power(2000.0, h8 + 6 * HOUR + 30_000)]);
    c.flush(true).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/history/samples?device={id}&part=main&capability=energy_meter&value=imported&from=2026-11-02T09:00:00Z&to=2026-11-02T15:00:00Z&resolution=1h"
        ),
        None,
        &[],
    )
    .await;
    let points = r.json["points"].as_array().cloned().unwrap_or_default();
    let hours: Vec<(i64, f64)> = points
        .iter()
        .filter_map(|p| Some((p[0].as_i64()?, p[1].as_f64()?)))
        .collect();
    assert_eq!(
        hours.iter().map(|x| x.0).collect::<Vec<_>>(),
        (0..7).map(|k| h8 + k * HOUR).collect::<Vec<_>>(),
        "{}",
        r.json
    );
    assert!(
        points.iter().all(|p| p.as_array().is_some_and(|p| p.len() == 2)),
        "no flags: {}",
        r.json
    );
    // Nothing while off; 30 s at half of 2 kW in the hour it came, 8.33 Wh
    // to the total's 0.1 Wh (16.7 Wh in all, 8.3 of them at 07:31).
    assert!(hours[..6].iter().all(|x| x.1 == 0.0), "{}", r.json);
    assert!(close(hours[6].1, 8.4), "{}", r.json);
}

/// A reading stamped after the core's clock (a device's clock that runs
/// ahead) is taken as read now: it opens no period of the future, so the
/// readings after it are not older than it, and they count on.
#[tokio::test]
async fn a_reading_stamped_after_the_clock_is_read_now() {
    use crate::history::flag;
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![device("meter", "energy_meter", &["energy_meter"])],
        true,
    );
    let key = (
        id_of(c, "meter"),
        "main".to_owned(),
        "energy_meter".to_owned(),
        "imported".to_owned(),
    );
    let meter = |x: f64, t: i64| {
        Reading::new("meter", "main", "energy_meter", "imported", Data::Number(x))
            .at(t)
            .quality(Quality::Fresh)
    };
    let now = homesm_base::time::now_ms();
    c.module_readings(MODULE, vec![meter(1000.0, now - 30 * MINUTE)]);
    c.module_readings(MODULE, vec![meter(1001.0, now + 365 * DAY)]);
    let after = homesm_base::time::now_ms();
    let (vid, read_at) = {
        let m = lock(&c.model);
        (m.value_ids[&key], m.values[&key].at)
    };
    assert!(read_at <= after, "taken as read now: {read_at}");
    c.module_readings(MODULE, vec![meter(1001.0, after)]);
    let hist = lock(&c.history);
    let r = hist.running_stats(vid, true).unwrap();
    assert!(r.start <= after && r.flags & flag::OLDER == 0, "{r:?}");
    assert!(
        hist.pending_numbers(vid, 0, i64::MAX)
            .iter()
            .all(|x| x.0 <= after),
        "stored as read now"
    );
}

// ------------------------------------------------------------------ costs that are never wrong

/// Whether `v` fits `schema` of the API's contract: the parts of JSON
/// Schema the contract's answers use (`$ref`, `type`, `required`,
/// `properties`, `items`, `enum`, `minimum`, `exclusiveMinimum`, `maximum`,
/// `maxItems`), each problem with where it is.
pub(super) fn conforms(schema: &Json, v: &Json, root: &Json, at: &str, problems: &mut Vec<String>) {
    if let Some(r) = schema.get("$ref").and_then(Json::as_str) {
        let name = r.trim_start_matches("#/components/schemas/");
        return conforms(&root["components"]["schemas"][name], v, root, at, problems);
    }
    let kind_of = |v: &Json| match v {
        Json::Null => "null",
        Json::Bool(_) => "boolean",
        Json::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    };
    let kinds: Vec<&str> = match &schema["type"] {
        Json::String(s) => vec![s.as_str()],
        Json::Array(a) => a.iter().filter_map(Json::as_str).collect(),
        _ => Vec::new(),
    };
    let k = kind_of(v);
    if !kinds.is_empty()
        && !kinds
            .iter()
            .any(|t| *t == k || (*t == "number" && k == "integer"))
    {
        problems.push(format!("{at}: {k}, not {kinds:?}"));
        return;
    }
    if let Some(e) = schema["enum"].as_array()
        && !e.contains(v)
    {
        problems.push(format!("{at}: {v} is not one of {e:?}"));
    }
    if let Some(x) = v.as_f64() {
        if schema["minimum"].as_f64().is_some_and(|m| x < m) {
            problems.push(format!("{at}: {x} below the minimum"));
        }
        if schema["exclusiveMinimum"].as_f64().is_some_and(|m| x <= m) {
            problems.push(format!("{at}: {x} not above the minimum"));
        }
        if schema["maximum"].as_f64().is_some_and(|m| x > m) {
            problems.push(format!("{at}: {x} above the maximum"));
        }
    }
    if let Some(o) = v.as_object() {
        for r in schema["required"].as_array().into_iter().flatten() {
            if let Some(r) = r.as_str()
                && !o.contains_key(r)
            {
                problems.push(format!("{at}: {r} is missing"));
            }
        }
        if let Some(p) = schema["properties"].as_object() {
            for (key, x) in o {
                match p.get(key) {
                    Some(s) => conforms(s, x, root, &format!("{at}/{key}"), problems),
                    None => problems.push(format!("{at}/{key}: not in the contract")),
                }
            }
        }
    }
    if let Some(a) = v.as_array() {
        if schema["maxItems"].as_u64().is_some_and(|m| a.len() as u64 > m) {
            problems.push(format!("{at}: more than maxItems"));
        }
        for (i, x) in a.iter().enumerate() {
            conforms(&schema["items"], x, root, &format!("{at}/{i}"), problems);
        }
    }
}

/// An answer of `GET /energy` as the contract has it (`EnergyUse`).
pub(super) fn fits_the_contract(v: &Json) {
    fits_schema_of("EnergyUse", v);
}

/// An answer as the contract's component `name` has it.
pub(super) fn fits_schema_of(name: &str, v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    conforms(&root["components"]["schemas"][name], v, &root, "", &mut problems);
    assert!(
        problems.is_empty(),
        "{problems:#?}
{v}"
    );
}

/// The fields of a counted part a test does not name: a consumer the
/// person may see, counted from the start.
pub(crate) fn plain() -> Counted {
    Counted {
        device: String::new(),
        part: "main".into(),
        value: None,
        out: None,
        how: How::Meter,
        counts: None,
        since: 0,
        role: Role::Consumer,
        source: None,
        parent: None,
        replaces: None,
        visible: true,
        net: false,
        until_meter: None,
        from_hour: None,
        until_hour: None,
        replaced_at: None,
    }
}

fn meter(device: &str, whole: bool) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(1),
        how: How::Meter,
        counts: None,
        since: 0,
        until_meter: None,
        role: if whole { Role::Grid } else { Role::Consumer },
        ..plain()
    }
}

/// A part's energy per hour, by the hour's start.
fn wh_by(list: &[(i64, f64)]) -> Hours {
    list.iter().map(|(h, e)| (*h, (*e, None))).collect()
}

/// An hour at a negative price costs below zero, and the answer fits the
/// contract; an hour without energy costs nothing whatever its price. With a
/// grid meter, the rest's cost is its cost less the parts', below zero too;
/// when the parts count more than the meter, the rest is below zero, never
/// clamped, with its reason.
#[test]
fn a_negative_price_hour_costs_below_zero() {
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-05-10T01:00:00Z"), at("2026-05-11T01:00:00Z"));
    let h0 = at("2026-05-10T12:00:00Z");
    // At midday the market pays for use: -0.1 an hour, then 0.5 an hour
    // the plug draws nothing, then 0.1.
    let prices: BTreeMap<i64, f64> = [(h0, -0.1), (h0 + HOUR, 0.5), (h0 + 2 * HOUR, 0.1)].into();
    let hourly = || {
        pricing(tariffs::device("d_price", 0.3, "EUR", None), &tz).map(|mut p| {
            p.set_device(
                "d_price".into(),
                Some(Hourly {
                    by: prices.clone(),
                    carried: None,
                }),
            );
            p
        })
    };
    let work = |parts: Vec<(Counted, Hours)>| Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing: hourly(),
        parts,
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now: to,
        ..Default::default()
    };
    let plug = wh_by(&[(h0, 1000.0), (h0 + HOUR, 0.0), (h0 + 2 * HOUR, 500.0)]);
    let a = answer(&work(vec![(meter("d_plug", false), plug.clone())]));
    fits_the_contract(&a);
    assert!(close(wh(&a, "energy_cost"), -0.1 + 0.05), "{a}");
    assert!(close(wh(&a, "cost"), -0.05), "{a}");
    assert!(close(wh(&a["parts"][0], "cost"), -0.05), "{a}");
    assert!(close(wh(&a["days"][0], "cost"), -0.05), "{a}");
    assert_eq!(
        a["fixed_price_hours"], 0,
        "every hour with energy had a price: {a}"
    );

    // The mains meter counted 1.5 kWh in the paid hour: the rest is 0.5 kWh
    // and gets 0.05 back.
    let mains = wh_by(&[(h0, 1500.0), (h0 + 2 * HOUR, 500.0)]);
    let a = answer(&work(vec![
        (meter("d_mains", true), mains),
        (meter("d_plug", false), plug.clone()),
    ]));
    fits_the_contract(&a);
    assert!(close(wh(&a["rest"], "wh"), 500.0), "{a}");
    assert!(close(wh(&a["rest"], "cost"), -0.05), "{a}");
    assert!(close(wh(&a["grid"], "cost"), -0.15 + 0.05), "{a}");
    assert!(a["rest"].get("reason").is_none(), "{a}");

    // A mains meter that counted less than the plug behind it.
    let mains = wh_by(&[(h0, 800.0), (h0 + 2 * HOUR, 500.0)]);
    let a = answer(&work(vec![
        (meter("d_mains", true), mains),
        (meter("d_plug", false), plug),
    ]));
    fits_the_contract(&a);
    assert!(close(wh(&a["rest"], "wh"), -200.0), "{a}");
    assert_eq!(a["rest"]["reason"], "meters_disagree", "{a}");
    assert!(
        close(wh(&a["rest"], "cost"), -0.08 + 0.05 - (-0.1 + 0.05)),
        "the meter's cost less the parts': {a}"
    );
    assert!(
        close(wh(&a, "energy_cost"), -0.08 + 0.05),
        "the meter's own figures: {a}"
    );
}

/// Answers yes to a device's question for a role.
async fn answer_yes(c: &Arc<Core>, sa: &str, device: &str, ask: &str) {
    let r = call(
        c,
        As::Cookie(sa),
        None,
        "POST",
        "/energy/roles/answer",
        Some(json!({ "device": device, "ask": ask, "yes": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

/// A part of a device with several parts.
fn reading_of(id: &str, part: &str, cap: &str, value: &str, data: Data, t: i64) -> Reading {
    Reading::new(id, part, cap, value, data)
        .at(t)
        .quality(Quality::Fresh)
}

/// A device that gives the electricity price: its part `now`, and with
/// `ahead` the parts `hour_1` to `hour_36`, as the online module's.
fn price_device(id: &str, ahead: bool) -> proto::Device {
    let parts: Vec<String> = std::iter::once("now".to_owned())
        .chain((1..=if ahead { AHEAD } else { 0 }).map(|k| format!("hour_{k}")))
        .collect();
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts
            .into_iter()
            .map(|p| {
                Part::new(
                    p,
                    vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
                )
            })
            .collect(),
    )
    .kind("power_grid")
    .model("Test")
}

/// A plug drawing 100 Wh in every hour of `hours` (from the hour `first`):
/// a reading half an hour before the first hour and one in each.
fn plug_readings(first: i64, hours: i64, from_wh: f64) -> Vec<Reading> {
    (0..=hours)
        .map(|i| {
            reading_of(
                "plug",
                "main",
                "energy_meter",
                "imported",
                Data::Number(from_wh + 100.0 * i as f64),
                first + i * HOUR - 30 * MINUTE,
            )
        })
        .collect()
}

async fn energy_of(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

fn period(from: i64, to: i64) -> String {
    format!("from={}&to={}", format_rfc3339(from), format_rfc3339(to))
}

/// The price feed stops: it published its prices now and ahead at 00:00
/// and 01:00, then nothing for two days. Each hour after takes the price
/// published nearest ahead of it (part `hour_1` of 01:00 for 02:00, `hour_36`
/// of 01:00 for 13:00 the next day); the hours past what it published take
/// the tariff's fallback, and are counted.
#[tokio::test]
async fn a_feed_that_stops_takes_the_prices_published_ahead_then_the_fixed_price() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices", true),
        ],
        true,
    );
    set_device_price(c, &id_of(c, "prices"), 0.3, "EUR");
    let t0 = at("2026-10-20T01:00:00Z");
    // At 00:00 now 1.00 and k hours ahead 1.00 + k/100; at 01:00 2.00 and
    // 2.00 + k/100.
    for (i, base) in [(0, 1.0), (1, 2.0)] {
        let t = t0 + i * HOUR;
        let mut list = vec![reading_of(
            "prices",
            "now",
            "electricity_price",
            "price",
            Data::Number(base),
            t,
        )];
        for k in 1..=AHEAD {
            list.push(reading_of(
                "prices",
                &format!("hour_{k}"),
                "electricity_price",
                "price",
                Data::Number(base + k as f64 / 100.0),
                t,
            ));
        }
        c.module_readings(MODULE, list);
    }
    c.module_readings(MODULE, plug_readings(t0, 48, 1000.0));
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(t0, t0 + 48 * HOUR)).await;
    fits_the_contract(&a);
    assert_eq!(a["price"], "hourly", "{a}");
    assert!(close(wh(&a, "measured_wh"), 4800.0), "{a}");
    // 00:00 at 1.00, 01:00 at 2.00, 02:00 to 13:00 the next day at what 01:00
    // published (2.01 … 2.36), and 14:00 to 23:00 at the fixed 0.3.
    let ahead: f64 = (1..=36).map(|k| 2.0 + f64::from(k) / 100.0).sum();
    let want = 0.1 * (1.0 + 2.0 + ahead + 10.0 * 0.3);
    assert!(
        close(wh(&a, "energy_cost"), (want * 10_000.0).round() / 10_000.0),
        "{want}: {a}"
    );
    assert_eq!(a["fixed_price_hours"], 10, "{a}");
    // The first day alone: two of its hours priced now, 22 ahead.
    let a = energy_of(c, &sa, &period(t0, t0 + 24 * HOUR)).await;
    assert_eq!(a["fixed_price_hours"], 0, "{a}");
}

/// In a home whose day begins on a half hour (India, UTC+05:30), a day
/// after the feed stopped takes the prices published ahead for its hours
/// as a period of whole hours does: its hours are the whole hours of UTC.
#[tokio::test]
async fn a_day_that_begins_on_a_half_hour_takes_the_prices_published_ahead() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model).meta.tz = TimeZone::named("Asia/Kolkata").unwrap();
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices", true),
        ],
        true,
    );
    set_device_price(c, &id_of(c, "prices"), 0.3, "EUR");
    let t0 = at("2026-10-20T00:00:00Z");
    for (i, base) in [(0, 1.0), (1, 2.0)] {
        let t = t0 + i * HOUR;
        let mut list = vec![reading_of(
            "prices",
            "now",
            "electricity_price",
            "price",
            Data::Number(base),
            t,
        )];
        for k in 1..=AHEAD {
            list.push(reading_of(
                "prices",
                &format!("hour_{k}"),
                "electricity_price",
                "price",
                Data::Number(base + k as f64 / 100.0),
                t,
            ));
        }
        c.module_readings(MODULE, list);
    }
    c.module_readings(MODULE, plug_readings(t0, 48, 1000.0));
    c.flush(true).await;
    // 21 October in India: 18:30 to 18:30 UTC; its hours 19:00 to 18:00.
    let day = energy_of(c, &sa, "period=day&at=2026-10-21T06:00:00Z").await;
    fits_the_contract(&day);
    assert_eq!(
        span(&day),
        (at("2026-10-20T18:30:00Z"), at("2026-10-21T18:30:00Z")),
        "{day}"
    );
    assert!(close(wh(&day, "measured_wh"), 2400.0), "{day}");
    // 19:00 to 13:00 at what 01:00 published for them (k = 18 … 36), 14:00
    // to 18:00 at the fixed 0.3.
    let ahead: f64 = (18..=36).map(|k| 2.0 + f64::from(k) / 100.0).sum();
    let want = 0.1 * (ahead + 5.0 * 0.3);
    assert!(
        close(wh(&day, "energy_cost"), (want * 10_000.0).round() / 10_000.0),
        "{want}: {day}"
    );
    assert_eq!(day["fixed_price_hours"], 5, "{day}");
    // The same hours asked as whole hours give the same.
    let hours = energy_of(
        c,
        &sa,
        &period(at("2026-10-20T19:00:00Z"), at("2026-10-21T19:00:00Z")),
    )
    .await;
    assert_eq!(
        (&hours["energy_cost"], &hours["fixed_price_hours"]),
        (&day["energy_cost"], &day["fixed_price_hours"]),
        "{hours}"
    );
}

/// A source that reports its price only when it changes: its price holds
/// for the hours after, into a later period too; an hour before its first
/// price takes the home's.
#[tokio::test]
async fn a_price_reported_when_it_changes_holds_until_it_changes() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("tariff", false),
        ],
        true,
    );
    set_device_price(c, &id_of(c, "tariff"), 0.3, "EUR");
    let t0 = at("2026-10-20T01:00:00Z");
    let price =
        |x: f64, t: i64| reading_of("tariff", "now", "electricity_price", "price", Data::Number(x), t);
    c.module_readings(
        MODULE,
        vec![
            price(0.2, t0 + 15 * MINUTE),
            price(0.4, t0 + 5 * HOUR + 30 * MINUTE),
        ],
    );
    // 100 Wh in each hour from 23:00 the day before to 09:00, and two days
    // later in 48:00 and 49:00, going on from the level the meter stood at,
    // so the time between holds nothing to spread.
    c.module_readings(MODULE, plug_readings(t0 - HOUR, 11, 1000.0));
    c.module_readings(
        MODULE,
        (0..3)
            .map(|i| {
                reading_of(
                    "plug",
                    "main",
                    "energy_meter",
                    "imported",
                    Data::Number(2100.0 + 100.0 * f64::from(i)),
                    t0 + (47 + i64::from(i)) * HOUR + 30 * MINUTE,
                )
            })
            .collect(),
    );
    c.flush(true).await;
    // 23:00 at the fixed 0.3; 00:00 to 04:00 at 0.2; 05:00 to 09:00 at 0.4.
    let a = energy_of(c, &sa, &period(t0 - HOUR, t0 + 10 * HOUR)).await;
    fits_the_contract(&a);
    assert!(close(wh(&a, "measured_wh"), 1100.0), "{a}");
    assert!(
        close(wh(&a, "energy_cost"), 0.1 * (0.3 + 5.0 * 0.2 + 5.0 * 0.4)),
        "{a}"
    );
    assert_eq!(a["fixed_price_hours"], 1, "{a}");
    assert_eq!(a["price"], "hourly", "{a}");
    // Two days on, the price of before still holds.
    let a = energy_of(c, &sa, &period(t0 + 48 * HOUR, t0 + 50 * HOUR)).await;
    assert!(close(wh(&a, "measured_wh"), 200.0), "{a}");
    assert!(close(wh(&a, "energy_cost"), 0.2 * 0.4), "{a}");
    assert_eq!(a["fixed_price_hours"], 0, "{a}");
    // The plug was online and used nothing in between: no hour holds a
    // share of a gap.
    let a = energy_of(c, &sa, &period(t0 - HOUR, t0 + 50 * HOUR)).await;
    assert!(a.get("flags").is_none(), "{a}");
}

/// A home whose tariffs are in Danish kroner does not use the price of a
/// device tariff's device whose prices are in euros (or say no currency):
/// the answer says so, and every hour takes the tariff's fallback. One in
/// kroner is used.
#[tokio::test]
async fn a_price_in_another_currency_than_the_homes_is_refused() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices", true),
        ],
        true,
    );
    let prices = id_of(c, "prices");
    set_device_price(c, &prices, 0.25, "DKK");
    let t0 = at("2026-10-20T09:00:00Z");
    let price_now = |x: f64, currency: Option<&str>| {
        let mut list = vec![reading_of(
            "prices",
            "now",
            "electricity_price",
            "price",
            Data::Number(x),
            t0,
        )];
        if let Some(cur) = currency {
            list.push(reading_of(
                "prices",
                "now",
                "electricity_price",
                "currency",
                Data::Text(cur.into()),
                t0,
            ));
        }
        list
    };
    c.module_readings(MODULE, price_now(0.1, None));
    c.module_readings(MODULE, plug_readings(t0, 2, 1000.0));
    c.flush(true).await;
    let q = period(t0, t0 + 2 * HOUR);
    let a = energy_of(c, &sa, &q).await;
    fits_the_contract(&a);
    assert_eq!(
        a["price_refused"],
        json!({ "device": prices, "currency": "EUR", "home_currency": "DKK" }),
        "no currency is euros: {a}"
    );
    // Every hour at the fallback: priced as a fixed price is.
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("fixed"), Some(prices.as_str())),
        "{a}"
    );
    assert_eq!(a["fixed_price_hours"], 2, "{a}");
    assert!(close(wh(&a, "energy_cost"), 0.2 * 0.25), "{a}");
    c.module_readings(MODULE, price_now(0.1, Some("EUR")));
    let a = energy_of(c, &sa, &q).await;
    assert_eq!(a["price_refused"]["currency"], "EUR", "{a}");
    // In kroner: used for the hour it priced; the next took the home's.
    c.module_readings(MODULE, price_now(0.1, Some("DKK")));
    let a = energy_of(c, &sa, &q).await;
    assert!(a.get("price_refused").is_none(), "{a}");
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some(prices.as_str())),
        "{a}"
    );
    assert!(close(wh(&a, "energy_cost"), 0.1 * 0.1 + 0.1 * 0.25), "{a}");
    assert_eq!(a["fixed_price_hours"], 1, "{a}");
}

/// A device tariff in force only before the period (on the day before
/// its first, which a home whose day begins on a half hour reads prices
/// for) gives no `price_refused`: the refusal is said for a tariff in
/// force on a day of the period.
#[tokio::test]
async fn a_device_refused_the_day_before_the_period_is_not_said() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices", false),
        ],
        true,
    );
    let prices = id_of(c, "prices");
    let t0 = at("2026-10-20T09:00:00Z");
    c.module_readings(
        MODULE,
        vec![
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "price",
                Data::Number(0.1),
                t0,
            ),
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "currency",
                Data::Text("DKK".into()),
                t0,
            ),
        ],
    );
    c.module_readings(MODULE, plug_readings(t0, 2, 1000.0));
    c.flush(true).await;
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "device", "device": prices, "fallback": 0.3 } },
            { "valid_from": "2026-10-20", "price": { "kind": "fixed", "per_unit": 0.2 } },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let a = energy_of(c, &sa, "period=day&at=2026-10-20T13:00:00Z").await;
    fits_the_contract(&a);
    assert!(a.get("price_refused").is_none(), "{a}");
    assert_eq!(a["price"], "fixed", "{a}");
    assert!(close(wh(&a, "energy_cost"), 0.2 * 0.2), "{a}");
    // The day before, under the device tariff, says it.
    let a = energy_of(c, &sa, "period=day&at=2026-10-19T13:00:00Z").await;
    assert_eq!(a["price_refused"]["device"], prices.as_str(), "{a}");
}

/// Of a home's price devices, the one its device tariff names is used,
/// whichever comes first by id, and no other; the one it names in another
/// currency is refused, and its hours take the fallback.
#[tokio::test]
async fn a_device_tariff_uses_the_device_it_names() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("euros", false),
            price_device("kroner", false),
        ],
        true,
    );
    let (euros, kroner) = (id_of(c, "euros"), id_of(c, "kroner"));
    let t0 = at("2026-10-20T09:00:00Z");
    // Both at 0.2 a kWh, in the currency each says.
    let price_now = |device: &str, currency: &str| {
        vec![
            reading_of(device, "now", "electricity_price", "price", Data::Number(0.2), t0),
            reading_of(
                device,
                "now",
                "electricity_price",
                "currency",
                Data::Text(currency.into()),
                t0,
            ),
        ]
    };
    c.module_readings(MODULE, price_now("euros", "EUR"));
    c.module_readings(MODULE, price_now("kroner", "DKK"));
    c.module_readings(MODULE, plug_readings(t0, 2, 1000.0));
    c.flush(true).await;
    let q = period(t0, t0 + 2 * HOUR);
    // Ids are random: both orders, by which device's currency is which; the
    // tariff names the one in kroner.
    for (dkk, eur) in [(&kroner, &euros), (&euros, &kroner)] {
        if dkk == &euros {
            c.module_readings(MODULE, price_now("euros", "DKK"));
            c.module_readings(MODULE, price_now("kroner", "EUR"));
        }
        set_device_price(c, dkk, 0.25, "DKK");
        let a = energy_of(c, &sa, &q).await;
        fits_the_contract(&a);
        assert!(a.get("price_refused").is_none(), "{eur} refused: {a}");
        assert_eq!(a["price"], "hourly", "{a}");
        assert_eq!(a["price_device"], dkk.as_str(), "{a}");
        // Its price holds for the second hour too.
        assert!(close(wh(&a, "energy_cost"), 0.2 * 0.2), "{a}");
        assert_eq!(a["fixed_price_hours"], 0, "{a}");
    }
    // The tariff names the one in euros: it is refused, whatever the other
    // gives, and both hours take the fallback.
    for (eur, dkk) in [(&euros, &kroner), (&kroner, &euros)] {
        c.module_readings(
            MODULE,
            price_now(if eur == &euros { "euros" } else { "kroner" }, "EUR"),
        );
        c.module_readings(
            MODULE,
            price_now(if dkk == &euros { "euros" } else { "kroner" }, "DKK"),
        );
        set_device_price(c, eur, 0.25, "DKK");
        let a = energy_of(c, &sa, &q).await;
        fits_the_contract(&a);
        assert_eq!(
            a["price_refused"],
            json!({ "device": eur, "currency": "EUR", "home_currency": "DKK" }),
            "{a}"
        );
        assert_eq!(a["price"], "fixed", "{a}");
        assert_eq!(a["price_device"], eur.as_str(), "{a}");
        assert_eq!(a["fixed_price_hours"], 2, "{a}");
        assert!(close(wh(&a, "energy_cost"), 0.2 * 0.25), "{dkk} not used: {a}");
    }
}

/// An EV charger's energy is counted as a meter's; a charger with an energy
/// meter of its own is counted once.
#[tokio::test]
async fn chargers_count() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.3, "EUR", None);
    let charger = |id: &str, meter: bool| {
        let mut caps = vec![PartCapability::new("ev_charger").with_values(&["power", "energy"])];
        if meter {
            caps.push(PartCapability::new("energy_meter"));
        }
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .kind("ev_charger")
        .model("Test")
    };
    c.module_devices(
        MODULE,
        vec![charger("wallbox", false), charger("metered", true)],
        true,
    );
    let (wallbox, metered) = (id_of(c, "wallbox"), id_of(c, "metered"));
    // A charger is asked once, then counted.
    for d in [&wallbox, &metered] {
        answer_yes(c, &sa, d, "charger").await;
    }
    let t0 = at("2026-10-20T21:00:00Z");
    let mut list = Vec::new();
    for (i, e) in [(0, 10_000.0), (1, 17_000.0), (2, 21_000.0)] {
        let t = t0 + i * HOUR + 30 * MINUTE;
        list.push(reading_of(
            "wallbox",
            "main",
            "ev_charger",
            "energy",
            Data::Number(e),
            t,
        ));
        list.push(reading_of(
            "metered",
            "main",
            "ev_charger",
            "energy",
            Data::Number(e),
            t,
        ));
        list.push(reading_of(
            "metered",
            "main",
            "energy_meter",
            "imported",
            Data::Number(e),
            t,
        ));
    }
    c.module_readings(MODULE, list);
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(t0, t0 + 3 * HOUR)).await;
    fits_the_contract(&a);
    assert!(close(wh(&a, "measured_wh"), 2.0 * 11_000.0), "{a}");
    let mut listed: Vec<&str> = a["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["device"].as_str())
        .collect();
    listed.sort_unstable();
    let mut want = vec![wallbox.as_str(), metered.as_str()];
    want.sort_unstable();
    assert_eq!(listed, want, "each once: {a}");
    assert!(close(wh(&a["parts"][0], "cost"), 11.0 * 0.3), "{a}");
    assert_eq!(a["parts"][0]["estimated"], false);
}

/// An energy-from-power helper counts a part that measures power only: on
/// the power of a charger, or of a plug with an energy meter, it is left
/// out, so their energy is counted once, by their own meters; asked for
/// the helper alone, the helper is counted. Someone who may see the helper
/// and not the charger gets what anyone gets of it: the charger's meter
/// counts, inside what they may not see.
#[tokio::test]
async fn a_helper_on_a_part_with_a_meter_of_its_own_counts_nothing_again() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.3, "EUR", None);
    let wallbox = proto::Device::new(
        "wallbox",
        vec![Identifier::new("zigbee_ieee", "wallbox")],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![PartCapability::new("ev_charger").with_values(&["power", "energy"])],
        )],
    )
    .kind("ev_charger")
    .model("Test");
    c.module_devices(
        MODULE,
        vec![
            wallbox,
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device("heater", "heater", &["power_measurement"]),
        ],
        true,
    );
    let (wallbox, plug, heater) = (id_of(c, "wallbox"), id_of(c, "plug"), id_of(c, "heater"));
    answer_yes(c, &sa, &wallbox, "charger").await;
    let mut helpers = Vec::new();
    for (d, cap) in [
        (&wallbox, "ev_charger"),
        (&plug, "power_measurement"),
        (&heater, "power_measurement"),
    ] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/devices/helpers",
            Some(json!({
                "type": "energy",
                "name": format!("Energy of {d}"),
                "inputs": [{ "device": d, "part": "main", "capability": cap, "value": "power" }],
            })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        helpers.push(r.json["id"].as_str().unwrap().to_owned());
    }
    // 7 kW, 1 kW and 2 kW for ten minutes; the charger counts 1,167 Wh and
    // the plug 167 Wh. The helpers were made ten minutes before, so the
    // first power reads each one's total again, 0, at its time.
    let t0 = now_ms() - 20 * MINUTE;
    for id in &helpers {
        made_at(c, id, t0 - 10 * MINUTE);
    }
    for (i, (charged, used)) in [(10_000.0, 500.0), (11_167.0, 667.0)].into_iter().enumerate() {
        let t = t0 + i as i64 * 10 * MINUTE;
        c.module_readings(
            MODULE,
            vec![
                reading_of("wallbox", "main", "ev_charger", "power", Data::Number(7000.0), t),
                reading_of(
                    "wallbox",
                    "main",
                    "ev_charger",
                    "energy",
                    Data::Number(charged),
                    t,
                ),
                reading_of(
                    "plug",
                    "main",
                    "power_measurement",
                    "power",
                    Data::Number(1000.0),
                    t,
                ),
                reading_of("plug", "main", "energy_meter", "imported", Data::Number(used), t),
                reading_of(
                    "heater",
                    "main",
                    "power_measurement",
                    "power",
                    Data::Number(2000.0),
                    t,
                ),
            ],
        );
    }
    c.flush(true).await;
    let q = period(t0 - HOUR, now_ms());
    let listed = |a: &Json| {
        let mut l: Vec<String> = a["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["device"].as_str().map(str::to_owned))
            .collect();
        l.sort_unstable();
        l
    };
    let a = energy_of(c, &sa, &q).await;
    fits_the_contract(&a);
    assert!(
        close(wh(&a, "measured_wh"), 1167.0 + 167.0 + 333.3),
        "each counted once: {a}"
    );
    let mut want = vec![wallbox.clone(), plug.clone(), helpers[2].clone()];
    want.sort_unstable();
    assert_eq!(listed(&a), want, "{a}");
    // The charger's own answer counts it once.
    let a = energy_of(c, &sa, &format!("{q}&device={wallbox}")).await;
    assert!(close(wh(&a, "measured_wh"), 1167.0), "{a}");
    assert_eq!(listed(&a), vec![wallbox.clone()], "{a}");
    // The heater's answer is its helper's.
    let a = energy_of(c, &sa, &format!("{q}&device={heater}")).await;
    assert!(close(wh(&a, "measured_wh"), 333.3), "{a}");
    assert_eq!(
        a["parts"][0]["counts"],
        json!({ "device": heater, "part": "main" }),
        "{a}"
    );
    // The charger's helper alone, asked for itself.
    let a = energy_of(c, &sa, &format!("{q}&device={}", helpers[0])).await;
    assert!(close(wh(&a, "measured_wh"), 1166.7), "{a}");
    // Someone who may see the charger's helper and not the charger.
    let mia = person(
        c,
        "mia",
        Rights {
            home: Right::None,
            devices: [(helpers[0].clone(), Right::See)].into(),
            ..Default::default()
        },
    )
    .await;
    let a = energy_of(c, &session(c, &mia), &q).await;
    assert!(close(wh(&a, "measured_wh"), 0.0), "{a}");
    assert!(listed(&a).is_empty(), "{a}");
}

/// A helper on a part with a meter of its own counts every hour before the
/// meter's first stored hour, and the meter from that hour on: a plug whose
/// energy register only said it does not know leaves the heater's 166.7 Wh
/// of 09:00 counted by the helper, before the meter gives its first number
/// at 11:05 and after; a period across 11:00 counts the helper before it
/// and the meter from it, never both; the helper asked for alone has every
/// hour of its own.
#[tokio::test]
async fn a_helper_counts_until_its_part_s_meter_counts() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["onoff", "power_measurement", "energy_meter"],
        )],
        true,
    );
    let plug = id_of(c, "plug");
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({
            "type": "energy",
            "name": "Heater energy",
            "inputs": [{ "device": plug, "part": "main", "capability": "power_measurement", "value": "power" }],
        })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let helper = r.json["id"].as_str().unwrap().to_owned();
    let t0 = at("2026-10-13T10:00:00Z");
    made_at(c, &helper, t0 - 10 * MINUTE);
    let power = |t: i64| {
        reading_of(
            "plug",
            "main",
            "power_measurement",
            "power",
            Data::Number(1000.0),
            t,
        )
    };
    let meter = |x: Option<f64>, t: i64| match x {
        Some(x) => reading_of("plug", "main", "energy_meter", "imported", Data::Number(x), t),
        None => Reading::new("plug", "main", "energy_meter", "imported", Data::Null)
            .at(t)
            .quality(Quality::Unknown),
    };
    for t in [t0, t0 + 10 * MINUTE] {
        c.module_readings(MODULE, vec![power(t), meter(None, t)]);
    }
    c.flush(true).await;
    let earlier = period(t0, t0 + HOUR);
    let a = energy_of(c, &sa, &earlier).await;
    assert!(close(wh(&a, "measured_wh"), 166.7), "the helper counts: {a}");
    assert_eq!(a["parts"][0]["device"], json!(helper), "{a}");
    // The meter's first number at 11:05, and 100 Wh more by 11:35; the
    // helper counts 166.7 Wh more from 11:00 to 11:10.
    c.module_readings(
        MODULE,
        vec![
            power(t0 + 2 * HOUR),
            meter(Some(500.0), t0 + 2 * HOUR + 5 * MINUTE),
        ],
    );
    c.module_readings(
        MODULE,
        vec![
            power(t0 + 2 * HOUR + 10 * MINUTE),
            meter(Some(600.0), t0 + 2 * HOUR + 35 * MINUTE),
        ],
    );
    let a = energy_of(c, &sa, &earlier).await;
    assert!(close(wh(&a, "measured_wh"), 166.7), "still the helper's: {a}");
    assert_eq!(a["parts"][0]["device"], json!(helper), "{a}");
    c.flush(true).await;
    let a = energy_of(c, &sa, &earlier).await;
    assert!(close(wh(&a, "measured_wh"), 166.7), "written, the same: {a}");
    // Across the meter's first hour: the helper before it, the meter from it.
    let across = period(t0, t0 + 3 * HOUR);
    let a = energy_of(c, &sa, &across).await;
    fits_the_contract(&a);
    assert!(close(wh(&a, "measured_wh"), 166.7 + 100.0), "{a}");
    let parts: Vec<(String, f64)> = a["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["device"].as_str().unwrap().to_owned(), wh(p, "wh")))
        .collect();
    assert_eq!(parts, vec![(helper.clone(), 166.7), (plug.clone(), 100.0)], "{a}");
    // The helper's total read again at 11:00, after its power was silent,
    // closes the hour from 10:00, which is still the helper's: its flag
    // counts.
    assert_eq!(a["flags"], json!({ "no_power": 1 }), "{a}");
    // The plug's own answer is the same; the helper's alone has every hour.
    let a = energy_of(c, &sa, &format!("{across}&device={plug}")).await;
    assert!(close(wh(&a, "measured_wh"), 266.7), "{a}");
    let a = energy_of(c, &sa, &format!("{across}&device={helper}")).await;
    assert!(close(wh(&a, "measured_wh"), 333.3), "{a}");
}

/// A meter added a year after `stats.db`'s first hourly row: its first
/// stored hour is what the walk up from the table's first day finds, found
/// from where `stat_run` says its oldest rows can be (its rows written
/// newest first, by the upsert of a batch's and a package's rows): one day
/// read, in a fraction of the walk's steps. The old meter's is found too,
/// and a value `stat_run` holds nothing of is walked to from the table's
/// first day.
#[tokio::test]
async fn a_meter_s_first_hour_is_one_seek_from_stat_run() {
    let dir = std::env::temp_dir().join(format!("homesm-first-hour-{}", homesm_base::ids::random(8)));
    let db = crate::db::Db::open(&dir).unwrap();
    let t0 = at("2025-01-01T01:00:00Z");
    let first2 = t0 + 365 * DAY + 7 * HOUR;
    let now = t0 + 2 * 365 * DAY;
    db.call(move |dbs| {
        use rusqlite::OptionalExtension;
        let tx = dbs.stats.unchecked_transaction().unwrap();
        let insert = format!(
            "INSERT INTO stat_hour (d, value_id, start, sum, last, n) VALUES (?2 / {}, ?1, ?2, 1.0, 5.0, 6)",
            crate::db::HOUR_BUCKET
        );
        let put = |v: i64, start: i64| {
            tx.execute(&insert, rusqlite::params![v, start]).unwrap();
            // 3's rows say nothing in stat_run, as a measurement's.
            if v != 3 {
                crate::history::set_pointer(&tx, true, v, start, now).unwrap();
            }
        };
        // 1, the old meter, every hour of two years, oldest first; 2, added
        // a year later, newest first; 3 from half a year on.
        let mut t = t0;
        while t < now {
            put(1, t);
            t += HOUR;
        }
        let mut t = now - HOUR;
        while t >= first2 {
            put(2, t);
            t -= HOUR;
        }
        put(3, t0 + 180 * DAY);
        put(3, t0 + 181 * DAY);
        tx.commit().unwrap();
        let bound = |v: i64| -> Option<i64> {
            dbs.stats
                .query_row(FIRST_HOUR_FROM_SQL, [v], |r| r.get(0))
                .optional()
                .unwrap()
                .flatten()
        };
        assert_eq!([bound(1), bound(2), bound(3)], [Some(t0), Some(first2), None]);
        // The walk over every day the table holds, and its steps.
        let walk = |v: i64| -> (Option<i64>, i32) {
            let mut st = dbs.stats.prepare(&first_hour_sql()).unwrap();
            let first = st
                .query_row(rusqlite::params![i64::MIN, i64::MAX, v], |r| r.get(0))
                .optional()
                .unwrap();
            (first, st.get_status(rusqlite::StatementStatus::VmStep))
        };
        // The first stored hour and the steps of the walk it took: its
        // statements are those the connection keeps.
        let found = |v: i64| -> (Option<i64>, i32) {
            let vm = rusqlite::StatementStatus::VmStep;
            dbs.stats
                .prepare_cached(&first_hour_sql())
                .unwrap()
                .reset_status(vm);
            let first = first_stored_hour(&dbs.stats, v).unwrap();
            let steps = dbs
                .stats
                .prepare_cached(&first_hour_sql())
                .unwrap()
                .get_status(vm);
            (first, steps)
        };
        for (v, first) in [(1, t0), (2, first2), (3, t0 + 180 * DAY)] {
            let (walked, all_days) = walk(v);
            assert_eq!(walked, Some(first), "{v}");
            let (found, steps) = found(v);
            assert_eq!(found, walked, "{v}");
            if v == 2 {
                // Shown with --nocapture.
                println!("{steps} steps from stat_run's day, {all_days} walking every day");
                assert!(steps * 50 < all_days);
            }
        }
        Ok(())
    })
    .await
    .unwrap();
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

/// A home battery's charge is energy moved within the home, not used, and
/// what it discharges is used by the devices it feeds: its energy meter
/// (`imported` charged, `exported` discharged, as the capabilities have it)
/// is not counted as the home's use, beside a plug that is.
#[tokio::test]
async fn a_home_battery_s_charge_is_no_use() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    set_fixed(c, 0.3, "EUR", None);
    let battery = proto::Device::new(
        "battery",
        vec![Identifier::new("zigbee_ieee", "battery")],
        Availability::Online,
        vec![Part::new(
            "main",
            vec![
                PartCapability::new("energy_storage"),
                PartCapability::new("energy_meter").with_values(&["imported", "exported"]),
                PartCapability::new("power_measurement"),
            ],
        )],
    )
    .kind("home_battery")
    .model("Test");
    c.module_devices(
        MODULE,
        vec![
            battery,
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
        ],
        true,
    );
    let plug = id_of(c, "plug");
    let t0 = now_ms() - 30 * MINUTE;
    for (i, (charged, used)) in [(1_000.0, 500.0), (6_000.0, 800.0)].into_iter().enumerate() {
        let t = t0 + i as i64 * 20 * MINUTE;
        c.module_readings(
            MODULE,
            vec![
                reading_of(
                    "battery",
                    "main",
                    "energy_meter",
                    "imported",
                    Data::Number(charged),
                    t,
                ),
                reading_of("plug", "main", "energy_meter", "imported", Data::Number(used), t),
            ],
        );
    }
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(t0 - HOUR, now_ms())).await;
    fits_the_contract(&a);
    assert!(close(wh(&a, "measured_wh"), 300.0), "{a}");
    let listed: Vec<&str> = a["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["device"].as_str())
        .collect();
    assert_eq!(listed, vec![plug.as_str()], "{a}");
}
