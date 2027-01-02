//! Tariffs per home: the evaluation (a tariff change mid-month, a band
//! across midnight on a weekday and at the weekend, days of 23 and 25
//! hours, a band on a half hour, a time zone of half hours, a device
//! formula at a negative market price, a device without a price for an hour
//! or in another currency, standing charges per month and year that sum to
//! their fee, public holidays as weekend days), the check with its JSON
//! pointers, who reads and sets them, a second home on the first's, the
//! simple form of `PATCH /system`, the energy price in `meta` folded at
//! start, the presets, and a flat's move-out, through the API as the
//! program serves it.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, days_from_civil, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};

use super::super::{Counted, Hourly, Hours, How, Work, answer as energy_answer, days_of};
use super::*;
use crate::api::tests::{As, PASSWORD, call, hold_db, home, person, session, settle};
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn num(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

async fn ask(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Json) {
    let a = call(c, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await;
    (a.status, a.json)
}

fn band(days: &str, from: &str, to: &str, per_unit: f64) -> Json {
    json!({ "days": days, "from": from, "to": to, "per_unit": per_unit })
}

fn tou(bands: Vec<Json>, holidays_as_weekend: bool) -> Json {
    json!({ "kind": "time_of_use", "bands": bands, "holidays_as_weekend": holidays_as_weekend })
}

/// The tariffs of a body of `PUT /energy/tariffs` with these electricity
/// tariffs, in euros.
fn electricity(tariffs: Json) -> Json {
    json!({ "currency": "EUR", "media": { "electricity": { "tariffs": tariffs } } })
}

/// The tariffs of a body, checked.
fn read(v: Json) -> Tariffs {
    parse(&v, false).unwrap_or_else(|e| panic!("{:?}: {}", e.field, e.message))
}

/// The bands of a time-of-use price.
fn bands_of(t: &Tariffs) -> Vec<Band> {
    match &t.of(ELECTRICITY)[0].price {
        Price::TimeOfUse { bands, .. } => bands.clone(),
        p => panic!("{p:?}"),
    }
}

/// Weekdays dear from 06:00 to 22:00 and cheap across the night, the
/// weekend cheaper all day.
fn night_and_weekend() -> Json {
    tou(
        vec![
            band("weekdays", "06:00", "22:00", 0.3),
            band("weekdays", "22:00", "06:00", 0.1),
            band("weekend", "00:00", "24:00", 0.05),
        ],
        false,
    )
}

/// A band from 22:00 to 06:00 covers the clock times of each day of its
/// kind across midnight: Tuesday 23:00 and Wednesday 03:00 take it; the
/// night into Saturday is the weekend's from midnight, and the night into
/// Monday the weekdays' from midnight.
#[test]
fn a_band_across_midnight_prices_a_weekday_and_the_weekend() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let t = read(electricity(
        json!([{ "valid_from": null, "price": night_and_weekend() }]),
    ));
    let bands = bands_of(&t);
    let none = BTreeSet::new();
    // November: UTC+1. 2026-11-24 is a Tuesday.
    for (local_hour_utc, want) in [
        ("2026-11-24T23:00:00Z", 0.1),  // Tuesday 23:00
        ("2026-11-25T03:00:00Z", 0.1),  // Wednesday 03:00
        ("2026-11-25T05:00:00Z", 0.1),  // Wednesday 05:00
        ("2026-11-25T06:00:00Z", 0.3),  // Wednesday 06:00
        ("2026-11-25T21:00:00Z", 0.3),  // Wednesday 21:00
        ("2026-11-25T22:00:00Z", 0.1),  // Wednesday 22:00
        ("2026-11-27T23:00:00Z", 0.1),  // Friday 23:00
        ("2026-11-28T03:00:00Z", 0.05), // Saturday 03:00: the weekend's
        ("2026-11-29T23:00:00Z", 0.05), // Sunday 23:00
        ("2026-11-30T03:00:00Z", 0.1),  // Monday 03:00: a weekday's
    ] {
        let p = hour_price(&bands, false, &none, &tz, at(local_hour_utc));
        assert!(close(p, want), "{local_hour_utc}: {p}, not {want}");
    }
}

/// A band that begins at 06:30 prices the hour from 06:00 at the mean of
/// its four quarter hours; in India (UTC+05:30) the hour from 18:00 UTC is
/// 23:30 to 00:30, two quarters of a Friday and two of a Saturday.
#[test]
fn a_band_on_a_half_hour_prices_its_hour_at_the_mean_of_its_quarters() {
    let none = BTreeSet::new();
    let t = read(electricity(json!([{ "valid_from": null, "price": tou(vec![
        band("every_day", "00:00", "06:30", 0.1),
        band("every_day", "06:30", "24:00", 0.3),
    ], false) }])));
    let p = hour_price(
        &bands_of(&t),
        false,
        &none,
        &TimeZone::utc(),
        at("2026-11-24T06:00:00Z"),
    );
    assert!(close(p, 0.2), "{p}");
    let p = hour_price(
        &bands_of(&t),
        false,
        &none,
        &TimeZone::utc(),
        at("2026-11-24T07:00:00Z"),
    );
    assert!(close(p, 0.3), "{p}");
    let kolkata = TimeZone::named("Asia/Kolkata").unwrap();
    let t = read(electricity(json!([{ "valid_from": null, "price": tou(vec![
        band("weekdays", "00:00", "24:00", 0.2),
        band("weekend", "00:00", "24:00", 0.4),
    ], false) }])));
    // 2026-11-27 is a Friday.
    let p = hour_price(&bands_of(&t), false, &none, &kolkata, at("2026-11-27T18:00:00Z"));
    assert!(close(p, 0.3), "two quarters of Friday, two of Saturday: {p}");
}

/// A meter's 100 Wh in each hour from `from` to `to`.
fn every_hour(from: i64, to: i64) -> Hours {
    (0..)
        .map(|i| from + i * HOUR)
        .take_while(|h| *h < to)
        .map(|h| (h, (100.0, None)))
        .collect()
}

fn meter(device: &str) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(1),
        out: None,
        how: How::Meter,
        counts: None,
        since: 0,
        role: crate::energy::roles::Role::Consumer,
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

/// The answer of a period of a plug drawing 100 Wh every hour.
fn priced(pricing: Option<Pricing>, tz: &TimeZone, from: i64, to: i64) -> Json {
    energy_answer(&Work {
        from,
        to,
        days: days_of(tz, from, to, to + HOUR).unwrap(),
        pricing,
        parts: vec![(meter("d_plug"), every_hour(from, to))],
        flags: Vec::new(),
        unmetered: Vec::new(),
        one_device: false,
        rooms: None,
        now: to + HOUR,
        ..Default::default()
    })
}

/// The days the clocks change in London, under a time-of-use tariff of
/// every day (0.1 to 07:00, 0.3 to 20:00, 0.2 to midnight): the 23 hours of
/// the last Sunday of March and the 25 of the last Sunday of October are
/// each priced, and the day's standing charge counts once.
#[test]
fn days_of_23_and_25_hours_under_a_time_of_use_tariff() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let t = read(electricity(json!([{
        "valid_from": null,
        "price": tou(vec![
            band("every_day", "00:00", "07:00", 0.1),
            band("every_day", "07:00", "20:00", 0.3),
            band("every_day", "20:00", "24:00", 0.2),
        ], false),
        "standing_charge": { "amount": 0.5, "per": "day" },
    }])));
    for (from, to, hours, cost) in [
        // 00:00, 01:00, 03:00 … 06:00 at 0.1; 13 hours at 0.3; 4 at 0.2.
        (
            "2026-03-29T00:00:00Z",
            "2026-03-29T23:00:00Z",
            23,
            0.1 * (6.0 * 0.1 + 13.0 * 0.3 + 4.0 * 0.2),
        ),
        // 00:00, 01:00, 02:00 twice, 03:00 … 06:00 at 0.1.
        (
            "2026-10-24T23:00:00Z",
            "2026-10-26T00:00:00Z",
            25,
            0.1 * (8.0 * 0.1 + 13.0 * 0.3 + 4.0 * 0.2),
        ),
    ] {
        let a = priced(Pricing::new(&t, tz.clone()), &tz, at(from), at(to));
        assert_eq!(a["hours"].as_array().map(Vec::len), Some(hours), "{a}");
        assert!(close(num(&a, "measured_wh"), 100.0 * hours as f64), "{a}");
        assert!(
            close(num(&a, "energy_cost"), (cost * 1e4_f64).round() / 1e4),
            "{cost}: {a}"
        );
        assert_eq!(a["price"], "time_of_use", "{a}");
        assert!(a.get("unpriced_hours").is_none(), "every hour priced: {a}");
        assert_eq!(a["days_charged"], 1, "{a}");
        assert!(close(num(&a, "fixed_cost"), 0.5), "{a}");
    }
}

/// A device's price × factor + surcharge, × (1 + VAT ÷ 100): at a market
/// price of −0.05, (−0.05 + 0.12) × 1.19; an hour it gave none takes the
/// fallback.
#[test]
fn a_device_formula_with_a_negative_market_price() {
    let t = read(electricity(json!([{ "valid_from": null, "price": {
        "kind": "device", "device": "d_price", "factor": 1, "surcharge": 0.12, "vat": 19, "fallback": 0.3,
    } }])));
    let h0 = at("2026-05-10T12:00:00Z");
    let mut p = Pricing::new(&t, TimeZone::utc()).unwrap();
    p.set_device(
        "d_price".into(),
        Some(Hourly {
            by: [(h0, -0.05)].into(),
            carried: None,
        }),
    );
    let (x, fallback) = p.at(h0).unwrap();
    assert!(close(x, (-0.05 * 1.0 + 0.12) * 1.19) && !fallback, "{x}");
    assert!(close(x, 0.0833), "{x}");
    assert_eq!(p.at(h0 + HOUR), Some((0.3, true)));
}

/// A device tariff whose device gave a price for one hour of three: the
/// other two take the fallback and are counted; a device refused for its
/// currency gives every hour the fallback and says why.
#[test]
fn a_device_without_a_price_takes_the_fallback_and_is_counted() {
    let tz = TimeZone::utc();
    let (from, to) = (at("2026-05-10T11:00:00Z"), at("2026-05-10T14:00:00Z"));
    let t = read(electricity(json!([{ "valid_from": null, "price": {
        "kind": "device", "device": "d_price", "factor": 2, "surcharge": 0.1, "vat": 10, "fallback": 0.3,
    } }])));
    let mut p = Pricing::new(&t, tz.clone()).unwrap();
    p.set_device(
        "d_price".into(),
        Some(Hourly {
            by: [(from, 0.05)].into(),
            carried: None,
        }),
    );
    let a = priced(Some(p), &tz, from, to);
    // (0.05 × 2 + 0.1) × 1.1 = 0.22 for 0.1 kWh, then 0.3 twice.
    assert!(close(num(&a, "energy_cost"), 0.1 * (0.22 + 0.3 + 0.3)), "{a}");
    assert_eq!(a["fixed_price_hours"], 2, "{a}");
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some("d_price"))
    );
    assert!(a.get("price_refused").is_none(), "{a}");
    let mut p = Pricing::new(&t, tz.clone()).unwrap();
    p.set_device("d_price".into(), None);
    p.refused = Some(json!({ "device": "d_price", "currency": "DKK", "home_currency": "EUR" }));
    let a = priced(Some(p), &tz, from, to);
    assert!(close(num(&a, "energy_cost"), 0.1 * 0.9), "{a}");
    assert_eq!(a["fixed_price_hours"], 3, "{a}");
    assert_eq!(a["price_refused"]["currency"], "DKK", "{a}");
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("fixed"), Some("d_price")),
        "at the fallback, as a fixed price: {a}"
    );
}

/// Hours before the first tariff's day have no price: they cost nothing
/// and are counted; a period of two kinds of tariff is `mixed`.
#[test]
fn hours_before_the_first_tariff_have_no_price() {
    let tz = TimeZone::utc();
    let t = read(electricity(json!([
        { "valid_from": "2026-11-03", "price": { "kind": "fixed", "per_unit": 0.2 } },
        { "valid_from": "2026-11-04", "price": night_and_weekend() },
    ])));
    let a = priced(
        Pricing::new(&t, tz.clone()),
        &tz,
        at("2026-11-02T00:00:00Z"),
        at("2026-11-04T00:00:00Z"),
    );
    assert_eq!(a["unpriced_hours"], 24, "{a}");
    assert!(close(num(&a, "energy_cost"), 2.4 * 0.2), "{a}");
    assert_eq!(a["price"], "fixed", "{a}");
    let a = priced(
        Pricing::new(&t, tz.clone()),
        &tz,
        at("2026-11-03T00:00:00Z"),
        at("2026-11-05T00:00:00Z"),
    );
    assert_eq!(a["price"], "mixed", "{a}");
    assert!(a.get("unpriced_hours").is_none(), "{a}");
    let a = priced(
        Pricing::new(&t, tz.clone()),
        &tz,
        at("2026-10-02T00:00:00Z"),
        at("2026-10-03T00:00:00Z"),
    );
    assert!(a.get("price").is_none() && num(&a, "cost") == 0.0, "{a}");
}

/// The days of a month, a year or any days from one to another.
fn days(from: (i64, u32, u32), n: i64) -> Vec<i64> {
    let first = days_from_civil(from.0, from.1, from.2);
    (first..first + n).collect()
}

fn standing(amount: f64, per: &str) -> Vec<Tariff> {
    read(electricity(
        json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 },
        "standing_charge": { "amount": amount, "per": per } }]),
    ))
    .of(ELECTRICITY)
    .to_vec()
}

/// A monthly fee over February of 28 and of 29 days and over a month of 31
/// sums to exactly the fee, as a yearly one does over a leap year; part of
/// a month takes its days' share, and each day the tariff in force then.
#[test]
fn a_monthly_charge_sums_to_its_fee_and_a_yearly_one_over_a_leap_year() {
    let month = standing(9.99, "month");
    assert_eq!(
        standing_charges(&month, &days((2026, 2, 1), 28), None),
        Some((9.99, 28))
    );
    assert_eq!(
        standing_charges(&month, &days((2028, 2, 1), 29), None),
        Some((9.99, 29))
    );
    assert_eq!(
        standing_charges(&month, &days((2026, 1, 1), 31), None),
        Some((9.99, 31))
    );
    assert_eq!(
        standing_charges(&month, &days((2026, 1, 1), 59), None),
        Some((9.99 * 2.0, 59))
    );
    let (half, n) = standing_charges(&month, &days((2026, 1, 1), 15), None).unwrap();
    assert!(close(half, 9.99 * 15.0 / 31.0) && n == 15, "{half}");
    let year = standing(123.45, "year");
    assert_eq!(
        standing_charges(&year, &days((2028, 1, 1), 366), None),
        Some((123.45, 366))
    );
    assert_eq!(
        standing_charges(&year, &days((2026, 1, 1), 365), None),
        Some((123.45, 365))
    );
    // A day's charge, and a change on the 16th of January.
    assert_eq!(
        standing_charges(&standing(0.5, "day"), &days((2026, 1, 1), 31), None),
        Some((15.5, 31))
    );
    let change = read(electricity(json!([
        { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 10, "per": "month" } },
        { "valid_from": "2026-01-16", "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 20, "per": "month" } },
    ])));
    let (jan, _) = standing_charges(change.of(ELECTRICITY), &days((2026, 1, 1), 31), None).unwrap();
    assert!(close(jan, 10.0 * 15.0 / 31.0 + 20.0 * 16.0 / 31.0), "{jan}");
    assert_eq!(
        standing_charges(change.of(ELECTRICITY), &days((2026, 2, 1), 28), None),
        Some((20.0, 28))
    );
    assert_eq!(standing_charges(&month[..0], &days((2026, 2, 1), 28), None), None);
}

/// Each fault refused at its JSON pointer.
#[test]
fn the_check_names_each_fault_by_its_pointer() {
    let fault = |v: Json| {
        let e = parse(&v, false).expect_err("refused");
        (e.field.unwrap_or_default(), e.message)
    };
    let price = json!({ "kind": "fixed", "per_unit": 0.2 });
    // A clock time with a sign, which the contract's pattern refuses.
    for (from, to) in [("+1:15", "24:00"), ("00:00", "12:+0"), ("-0:00", "24:00")] {
        let (field, _) = fault(electricity(json!([{ "valid_from": null, "price": tou(vec![
            band("every_day", from, to, 0.1),
        ], false) }])));
        assert!(
            field.starts_with("/media/electricity/tariffs/0/price/bands/0/"),
            "{from}-{to}: {field}"
        );
    }
    assert_eq!(parse_clock("01:15", false), Some(5));
    assert_eq!(parse_clock("+1:15", false), None);
    // A weekday's 06:15 in no band.
    let (field, msg) = fault(electricity(json!([{ "valid_from": null, "price": tou(vec![
        band("weekdays", "00:00", "06:15", 0.1),
        band("weekdays", "06:30", "24:00", 0.3),
        band("weekend", "00:00", "24:00", 0.1),
    ], false) }])));
    assert_eq!(
        (field.as_str(), msg.as_str()),
        (
            "/media/electricity/tariffs/0/price/bands",
            "a weekday's 06:15 is in no band"
        )
    );
    // A weekday's 11:00 in two bands.
    let (field, msg) = fault(electricity(json!([{ "valid_from": null, "price": tou(vec![
        band("weekdays", "00:00", "12:00", 0.1),
        band("every_day", "11:00", "24:00", 0.3),
        band("weekend", "00:00", "11:00", 0.1),
    ], false) }])));
    assert_eq!(
        (field.as_str(), msg.as_str()),
        (
            "/media/electricity/tariffs/0/price/bands/1",
            "a weekday's 11:00 is in band 0 too"
        )
    );
    // A weekend's quarter left open by a band across midnight of weekdays only.
    let (field, msg) = fault(electricity(json!([{ "valid_from": null, "price": tou(vec![
        band("every_day", "06:00", "22:00", 0.3),
        band("weekdays", "22:00", "06:00", 0.1),
    ], false) }])));
    assert_eq!(
        (field.as_str(), msg.as_str()),
        (
            "/media/electricity/tariffs/0/price/bands",
            "a weekend day's 00:00 is in no band"
        )
    );
    // Two from the start; the second null.
    let (field, _) = fault(electricity(
        json!([{ "valid_from": null, "price": price }, { "valid_from": null, "price": price }]),
    ));
    assert_eq!(field, "/media/electricity/tariffs/1/valid_from");
    // A date that is not one, the same day twice, days out of order.
    for (days, i) in [
        (["2026-01-01", "2026-02-30"], 1),
        (["2026-03-01", "2026-03-01"], 1),
        (["2026-03-01", "2026-02-01"], 1),
    ] {
        let (field, _) = fault(electricity(
            json!([{ "valid_from": days[0], "price": price }, { "valid_from": days[1], "price": price }]),
        ));
        assert_eq!(
            field,
            format!("/media/electricity/tariffs/{i}/valid_from"),
            "{days:?}"
        );
    }
    // A share of the import price on import; a capacity fee on gas; a
    // calorific value on electricity; a medium that is none.
    let (field, _) = fault(electricity(
        json!([{ "valid_from": null, "price": { "kind": "share", "share": 0.8 } }]),
    ));
    assert_eq!(field, "/media/electricity/tariffs/0/price/kind");
    let (field, _) = fault(json!({ "currency": "EUR", "media": { "gas": { "tariffs": [
        { "valid_from": null, "price": price, "capacity_fee": { "per_kw": 4, "basis": "top3_hours_month" } }] } } }));
    assert_eq!(field, "/media/gas/tariffs/0/capacity_fee");
    let (field, _) = fault(electricity(
        json!([{ "valid_from": null, "price": price, "calorific_value": 11 }]),
    ));
    assert_eq!(field, "/media/electricity/tariffs/0/calorific_value");
    let (field, _) = fault(json!({ "currency": "EUR", "media": { "steam": { "tariffs": [] } } }));
    assert_eq!(field, "/media/steam");
    // Over the limits: 51 tariffs, 25 bands; a price over 100,000.
    let many: Vec<Json> = (0..51)
        .map(|i| json!({ "valid_from": format!("2026-01-{:02}", i % 28 + 1), "price": price }))
        .collect();
    assert_eq!(fault(electricity(json!(many))).0, "/media/electricity/tariffs");
    let bands: Vec<Json> = (0..25)
        .map(|i| band("every_day", &clock(i), &clock(i + 1), 0.1))
        .collect();
    assert_eq!(
        fault(electricity(
            json!([{ "valid_from": null, "price": tou(bands, false) }])
        ))
        .0,
        "/media/electricity/tariffs/0/price/bands"
    );
    let (field, _) = fault(electricity(
        json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 100_001 } }]),
    ));
    assert_eq!(field, "/media/electricity/tariffs/0/price/per_unit");
    // Every medium and kind that fits is taken, and given back as it came.
    let all = json!({ "currency": "EUR", "media": {
        "electricity": { "billing_day": 15, "tariffs": [
            { "valid_from": null, "price": price, "standing_charge": { "amount": 9.5, "per": "month" },
              "capacity_fee": { "per_kw": 4.2, "basis": "top_quarter_hour_month" } }] },
        "electricity_export": { "tariffs": [{ "valid_from": null, "price": { "kind": "share", "share": 0.8 } }] },
        "gas": { "tariffs": [{ "valid_from": "2026-01-01", "price": { "kind": "fixed", "per_unit": -0.01 }, "calorific_value": 11.2 }] },
        "water": { "tariffs": [{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 2.1 }, "standing_charge": { "amount": 40.5, "per": "year" } }] },
        "heat": { "tariffs": [] },
    } });
    let t = read(all.clone());
    let mut kept = all["media"].clone();
    kept.as_object_mut().unwrap().remove("heat");
    assert_eq!(t.version()["media"], kept, "a medium with nothing is left out");
    assert_eq!(parse(&t.version(), true).unwrap(), t);
}

// ------------------------------------------------------------------ through the API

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

/// A device that gives the electricity price on its part `now`.
fn price_device(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(
            "now",
            vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
        )],
    )
    .kind("power_grid")
    .model("Test")
}

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn reading_of(id: &str, part: &str, cap: &str, value: &str, data: Data, t: i64) -> Reading {
    Reading::new(id, part, cap, value, data)
        .at(t)
        .quality(Quality::Fresh)
}

/// A plug drawing 100 Wh in every hour of `hours` from the hour `first`.
fn plug_readings(first: i64, hours: i64) -> Vec<Reading> {
    (0..=hours)
        .map(|i| {
            reading_of(
                "plug",
                "main",
                "energy_meter",
                "imported",
                Data::Number(1000.0 + 100.0 * i as f64),
                first + i * HOUR - 30 * MINUTE,
            )
        })
        .collect()
}

/// A home with a plug that counts energy, its readings in `hours` hours
/// from `first`; Amy administers it. Answers Amy's session and the plug.
async fn plug_home(h: &crate::api::tests::Home, first: i64, hours: i64) -> (String, String) {
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "plug",
            "plug",
            &["onoff", "power_measurement", "energy_meter"],
        )],
        true,
    );
    c.module_readings(MODULE, plug_readings(first, hours));
    c.flush(true).await;
    (s, id_of(c, "plug"))
}

async fn put(c: &Arc<Core>, s: &str, path: &str, body: Json) -> Json {
    let (st, v) = ask(c, s, "PUT", path, Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

async fn energy(c: &Arc<Core>, s: &str, q: &str) -> Json {
    let (st, v) = ask(c, s, "GET", &format!("/energy?{q}"), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

/// A tariff that changes on 15 October: the 14th takes the old price and
/// its daily charge (2 a day), the 15th the new price and its monthly fee's
/// share (31 a month, 1 a day), and the month's charges add up day by day.
#[tokio::test]
async fn a_tariff_change_mid_month() {
    let h = home().await;
    // From midnight of 14 October in London (UTC+1), 48 hours.
    let (s, _) = plug_home(&h, at("2026-10-13T23:00:00Z"), 48).await;
    let c = &h.core;
    let v = put(
        c,
        &s,
        "/energy/tariffs",
        electricity(json!([
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 2, "per": "day" } },
            { "valid_from": "2026-10-15", "price": { "kind": "fixed", "per_unit": 0.3 }, "standing_charge": { "amount": 31, "per": "month" } },
        ])),
    )
    .await;
    assert_eq!(v["own"], true, "{v}");
    let a = energy(c, &s, "period=month&at=2026-10-14T13:00:00Z").await;
    assert!(close(num(&a["days"][13], "cost"), 2.4 * 0.2), "the 14th: {a}");
    assert!(close(num(&a["days"][14], "cost"), 2.4 * 0.3), "the 15th: {a}");
    assert!(close(num(&a, "energy_cost"), 2.4 * 0.5), "{a}");
    // 14 days at 2, and 17 of the 31 days of the monthly fee.
    assert!(
        close(num(&a, "fixed_cost"), 14.0 * 2.0 + 31.0 * 17.0 / 31.0),
        "{a}"
    );
    assert_eq!(
        (a["days_charged"].as_i64(), a["price"].as_str()),
        (Some(31), Some("fixed"))
    );
    let a = energy(c, &s, "period=day&at=2026-10-14T13:00:00Z").await;
    assert!(close(num(&a, "cost"), 0.48 + 2.0), "{a}");
    let a = energy(c, &s, "period=day&at=2026-10-15T13:00:00Z").await;
    assert!(close(num(&a, "cost"), 0.72 + 1.0), "{a}");
}

/// A home's day documents' mark of days to make again (stats.db), cleared.
async fn take_mark(c: &Arc<Core>) -> Option<i64> {
    use rusqlite::OptionalExtension;
    c.db.call(|dbs| {
        let e = |e: rusqlite::Error| e.to_string();
        let m = dbs
            .stats
            .query_row(
                "SELECT from_day FROM energy_redo WHERE home = ?1",
                [FIRST_HOME],
                |r| r.get(0),
            )
            .optional()
            .map_err(e)?;
        dbs.stats
            .execute("DELETE FROM energy_redo WHERE home = ?1", [FIRST_HOME])
            .map_err(e)?;
        Ok(m)
    })
    .await
    .unwrap()
}

/// With a billing day, a monthly standing charge is spread over the
/// billing cycle's days: the cycle of 15 October to 14 November (31 days)
/// takes the 12.00 fee whole, a day of it 12/31, and the calendar month of
/// November its 14 days of that cycle and 16 of the next (30 days);
/// without a billing day, the calendar month as before.
#[tokio::test]
async fn a_monthly_charge_is_spread_over_the_billing_cycle() {
    let month = standing(12.0, "month");
    assert_eq!(
        standing_charges(&month, &days((2026, 10, 15), 31), Some(15)),
        Some((12.0, 31))
    );
    let (november, n) = standing_charges(&month, &days((2026, 11, 1), 30), Some(15)).unwrap();
    assert!(
        close(november, 12.0 * 14.0 / 31.0 + 12.0 * 16.0 / 30.0) && n == 30,
        "{november}"
    );
    assert_eq!(
        standing_charges(&month, &days((2026, 11, 1), 30), None),
        Some((12.0, 30))
    );
    let h = home().await;
    let (s, _) = plug_home(&h, at("2026-10-14T23:00:00Z"), 24).await;
    let c = &h.core;
    put(
        c,
        &s,
        "/energy/tariffs",
        json!({ "currency": "EUR", "media": { "electricity": { "billing_day": 15, "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 12, "per": "month" } },
        ] } } }),
    )
    .await;
    let a = energy(c, &s, "period=billing&at=2026-10-20T13:00:00Z").await;
    assert!(
        close(num(&a, "fixed_cost"), 12.0),
        "the cycle sums to its fee: {a}"
    );
    assert_eq!(a["days_charged"], 31, "{a}");
    let a = energy(c, &s, "period=day&at=2026-10-20T13:00:00Z").await;
    assert!(
        (num(&a, "fixed_cost") - 12.0 / 31.0).abs() < 1e-4,
        "a day of the cycle: {a}"
    );
}

/// What a time-of-use tariff that takes public holidays as weekend days
/// prices moves with the home's holiday area: a new area marks the days
/// from the tariff's first to be made again; a billing day moved under a
/// monthly standing charge marks every day.
#[tokio::test]
async fn a_holiday_area_or_billing_day_changed_makes_the_days_again() {
    let h = home().await;
    let (s, _) = plug_home(&h, at("2026-06-23T23:00:00Z"), 24).await;
    let c = &h.core;
    let body = |billing_day: u32| {
        json!({ "currency": "EUR", "media": { "electricity": { "billing_day": billing_day, "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "standing_charge": { "amount": 12, "per": "month" } },
            { "valid_from": "2026-03-01", "price": tou(vec![
                band("weekdays", "00:00", "24:00", 0.3),
                band("weekend", "00:00", "24:00", 0.1),
            ], true) },
        ] } } })
    };
    put(c, &s, "/energy/tariffs", body(1)).await;
    take_mark(c).await;
    put(c, &s, "/holidays/settings/home", json!({ "areas": ["GB-SCT"] })).await;
    assert_eq!(
        take_mark(c).await,
        Some(days_from_civil(2026, 3, 1)),
        "from the first day the tariff priced by holidays"
    );
    put(c, &s, "/energy/tariffs", body(15)).await;
    assert_eq!(
        take_mark(c).await,
        Some(i64::MIN),
        "every day, for the monthly fee"
    );
}

/// With `holidays_as_weekend`, Good Friday (3 April 2026,
/// the home's holiday area from its time zone) takes the weekend's
/// band; the Thursday before is a weekday, and without it so is the
/// holiday.
#[tokio::test]
async fn a_public_holiday_takes_the_weekends_band() {
    let h = home().await;
    let (s, _) = plug_home(&h, at("2026-04-01T23:00:00Z"), 48).await;
    let c = &h.core;
    let holiday = days_from_civil(2026, 4, 3);
    assert!(
        holidays_of(c, FIRST_HOME, "Europe/London", holiday - 1, holiday + 1).contains(&holiday),
        "Good Friday is a holiday of the home's area"
    );
    for (holidays, friday) in [(true, 0.1), (false, 0.3)] {
        put(
            c,
            &s,
            "/energy/tariffs",
            electricity(json!([{ "valid_from": null, "price": tou(vec![
                band("weekdays", "00:00", "24:00", 0.3),
                band("weekend", "00:00", "24:00", 0.1),
            ], holidays) }])),
        )
        .await;
        let a = energy(c, &s, "period=day&at=2026-04-03T13:00:00Z").await;
        assert!(close(num(&a, "energy_cost"), 2.4 * friday), "{holidays}: {a}");
        let a = energy(c, &s, "period=day&at=2026-04-02T13:00:00Z").await;
        assert!(close(num(&a, "energy_cost"), 2.4 * 0.3), "{holidays}: {a}");
    }
}

/// A device tariff through the API: its device must be one that gives the
/// electricity price; its formula prices the hour the device
/// gave a price for, its fallback the others, which are counted; a device
/// in another currency is refused.
#[tokio::test]
async fn a_device_tariff_prices_by_its_formula_and_falls_back() {
    let h = home().await;
    let t0 = at("2026-10-20T09:00:00Z");
    let (s, plug) = plug_home(&h, t0, 3).await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices"),
        ],
        true,
    );
    let prices = id_of(c, "prices");
    let tariff = |d: &str| {
        electricity(json!([{ "valid_from": null, "price": {
            "kind": "device", "device": d, "factor": 2, "surcharge": 0.1, "vat": 10, "fallback": 0.3 } }]))
    };
    for d in [plug.as_str(), "d_none"] {
        let (st, e) = ask(c, &s, "PUT", "/energy/tariffs", Some(tariff(d))).await;
        assert_eq!(
            (st, e["error"]["field"].as_str()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("/media/electricity/tariffs/0/price/device")
            ),
            "{d}: {e}"
        );
    }
    put(c, &s, "/energy/tariffs", tariff(&prices)).await;
    c.module_readings(
        MODULE,
        vec![
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "price",
                Data::Number(0.05),
                t0,
            ),
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "currency",
                Data::Text("EUR".into()),
                t0,
            ),
        ],
    );
    c.flush(true).await;
    let q = format!("from={}&to={}", format_rfc3339(t0), format_rfc3339(t0 + 3 * HOUR));
    // A price now holds for the next hours of a source that reports it as
    // it changes: none ahead, so the hour after it is carried.
    let a = energy(c, &s, &q).await;
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some(prices.as_str()))
    );
    assert!(
        close(num(&a, "energy_cost"), 0.3 * (0.05 * 2.0 + 0.1) * 1.1),
        "{a}"
    );
    assert_eq!(a["fixed_price_hours"], 0, "{a}");
    c.module_readings(
        MODULE,
        vec![reading_of(
            "prices",
            "now",
            "electricity_price",
            "currency",
            Data::Text("DKK".into()),
            t0 + MINUTE,
        )],
    );
    let a = energy(c, &s, &q).await;
    assert_eq!(
        a["price_refused"],
        json!({ "device": prices, "currency": "DKK", "home_currency": "EUR" }),
        "{a}"
    );
    assert_eq!(a["fixed_price_hours"], 3, "{a}");
    assert!(close(num(&a, "energy_cost"), 0.3 * 0.3), "{a}");
}

/// A flat on the installation's default, whose device tariff names the
/// first home's price device, is priced hour by hour by that device, as the
/// first home is; a tariff of the flat's own may name it too.
#[tokio::test]
async fn the_default_s_price_device_prices_every_home() {
    let h = home().await;
    let t0 = at("2026-10-20T09:00:00Z");
    let (s, plug) = plug_home(&h, t0, 3).await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            price_device("prices"),
        ],
        true,
    );
    let prices = id_of(c, "prices");
    let tariff = electricity(json!([{ "valid_from": null, "price": {
        "kind": "device", "device": prices, "fallback": 0.3 } }]));
    put(c, &s, "/energy/tariffs", tariff.clone()).await;
    c.module_readings(
        MODULE,
        vec![
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "price",
                Data::Number(0.05),
                t0,
            ),
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "currency",
                Data::Text("EUR".into()),
                t0,
            ),
        ],
    );
    c.flush(true).await;
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    // The plug is the flat's; the price device stays the first home's.
    lock(&c.model).devices.get_mut(&plug).unwrap().home = fid.clone();
    let q = format!("from={}&to={}", format_rfc3339(t0), format_rfc3339(t0 + 3 * HOUR));
    let a = energy(c, &s, &q).await;
    assert!(close(num(&a, "measured_wh"), 0.0), "the plug is the flat's: {a}");
    let (st, a) = ask(c, &s, "GET", &format!("/homes/{fid}/api/energy?{q}"), None).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some(prices.as_str())),
        "{a}"
    );
    assert_eq!(a["fixed_price_hours"], 0, "{a}");
    assert!(close(num(&a, "energy_cost"), 0.3 * 0.05), "{a}");
    // Its own tariff naming the first home's device is taken.
    let (st, v) = ask(
        c,
        &s,
        "PUT",
        &format!("/homes/{fid}/api/energy/tariffs"),
        Some(tariff),
    )
    .await;
    assert_eq!((st, v["own"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
}

/// A price device removed: the tariff that priced by it prices at its
/// fallback from then on, a fixed price with its day and standing charge
/// kept, recorded as a change the core made (no person); the other media
/// stay as they were.
#[tokio::test]
async fn a_device_tariff_whose_device_is_removed_prices_at_its_fallback() {
    let h = home().await;
    let (s, _) = plug_home(&h, at("2026-10-20T09:00:00Z"), 1).await;
    let c = &h.core;
    c.module_devices(MODULE, vec![price_device("prices")], false);
    let prices = id_of(c, "prices");
    let gas = json!({ "tariffs": [{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.07 } }] });
    put(
        c,
        &s,
        "/energy/tariffs",
        json!({ "currency": "EUR", "media": {
            "electricity": { "billing_day": 15, "tariffs": [
                { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } },
                { "valid_from": "2026-10-01", "price": { "kind": "device", "device": prices, "fallback": 0.3 },
                  "standing_charge": { "amount": 9, "per": "month" } },
            ] },
            "gas": gas,
        } }),
    )
    .await;
    let (st, op) = ask(c, &s, "DELETE", &format!("/devices/{prices}"), None).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    // The fallback is set by a task of its own, under the tariffs' guard.
    for _ in 0..200 {
        if devices_of(&lock(&c.model).tariffs.of(FIRST_HOME).unwrap().0).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (_, v) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        v["media"]["electricity"],
        json!({ "billing_day": 15, "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } },
            { "valid_from": "2026-10-01", "price": { "kind": "fixed", "per_unit": 0.3 },
              "standing_charge": { "amount": 9.0, "per": "month" } },
        ] }),
        "{v}"
    );
    assert_eq!(v["media"]["gas"], gas, "{v}");
    let (_, list) = ask(c, &s, "GET", "/changes?limit=1", None).await;
    let change = &list["entries"][0];
    assert_eq!(change["what"], "tariffs.changed", "{list}");
    assert!(change.get("by").is_none(), "the core's change: {change}");
    // As written: a core that starts on the folder reads the same.
    let stored = {
        let home = FIRST_HOME.to_owned();
        c.db.call(move |dbs| Ok(snap(&dbs.home, &home))).await.unwrap()
    };
    assert_eq!(
        stored.map(|v| v["media"]["electricity"]["tariffs"][1]["price"].clone()),
        Some(json!({ "kind": "fixed", "per_unit": 0.3 }))
    );
}

/// Reading the tariffs takes a right to see the home's energy: a guest
/// with none is refused, one whose room holds a plug that counts energy
/// reads them. Setting them takes `configure`.
#[tokio::test]
async fn who_reads_and_who_sets_the_tariffs() {
    let h = home().await;
    let (s, plug) = plug_home(&h, at("2026-10-20T09:00:00Z"), 1).await;
    let c = &h.core;
    let body = electricity(json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } }]));
    put(c, &s, "/energy/tariffs", body.clone()).await;
    let user = |name: &'static str, rights: Rights| {
        let c = c.clone();
        async move {
            let id = person(&c, name, rights).await;
            session(&c, &id)
        }
    };
    let sees = user(
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let (st, v) = ask(c, &sees, "GET", "/energy/tariffs", None).await;
    assert_eq!((st, v["currency"].as_str()), (StatusCode::OK, Some("EUR")), "{v}");
    let (st, _) = ask(c, &sees, "PUT", "/energy/tariffs", Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "control is not configure");
    let (st, _) = ask(c, &sees, "DELETE", "/energy/tariffs", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let configures = user(
        "cy",
        Rights {
            home: Right::Configure,
            ..Rights::default()
        },
    )
    .await;
    let (st, v) = ask(c, &configures, "PUT", "/energy/tariffs", Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // A guest of the hall: nothing to see until the plug is there.
    let guest = user(
        "di",
        Rights {
            home: Right::None,
            places: [("p_hall".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    let (st, _) = ask(c, &guest, "GET", "/energy/tariffs", None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "a guest who sees no energy");
    let (st, d) = ask(
        c,
        &s,
        "PATCH",
        &format!("/devices/{plug}"),
        Some(json!({ "place": "p_hall" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let (st, v) = ask(c, &guest, "GET", "/energy/tariffs", None).await;
    assert_eq!((st, v["own"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    let (st, _) = ask(c, &guest, "PUT", "/energy/tariffs", Some(electricity(json!([])))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, p) = ask(c, &guest, "GET", "/energy/tariffs/presets", None).await;
    assert_eq!(st, StatusCode::OK, "{p}");
}

/// A second home without tariffs of its own uses the first's (`own`
/// false); after a `PUT` it has its own, the first's untouched; `DELETE`
/// takes it back to the default, and undoing that gives its own back. The
/// first home's are not taken away.
#[tokio::test]
async fn a_second_home_uses_the_first_homes_until_it_has_its_own() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (_, v) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(v, json!({ "own": false, "media": {} }), "none set yet");
    let first = electricity(json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } }]));
    put(c, &s, "/energy/tariffs", first.clone()).await;
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Cottage" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    let f = |p: &str| format!("/homes/{fid}/api{p}");
    let (_, v) = ask(c, &s, "GET", &f("/energy/tariffs"), None).await;
    assert_eq!(
        (v["own"].as_bool(), &v["media"]),
        (Some(false), &first["media"]),
        "{v}"
    );
    let (_, sys) = ask(c, &s, "GET", &f("/system"), None).await;
    assert_eq!(
        sys["energy"],
        json!({ "currency": "EUR", "price_per_kwh": 0.2 }),
        "{sys}"
    );
    let own = json!({ "currency": "DKK", "media": { "electricity": { "tariffs": [
        { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.3 } }] } } });
    let v = put(c, &s, &f("/energy/tariffs"), own.clone()).await;
    assert_eq!(
        (v["own"].as_bool(), v["currency"].as_str()),
        (Some(true), Some("DKK"))
    );
    let (_, v) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        (v["own"].as_bool(), v["currency"].as_str()),
        (Some(true), Some("EUR")),
        "the first's: {v}"
    );
    let (st, v) = ask(c, &s, "DELETE", &f("/energy/tariffs"), None).await;
    assert_eq!(
        (st, v["own"].as_bool(), v["currency"].as_str()),
        (StatusCode::OK, Some(false), Some("EUR"))
    );
    let rows: i64 = {
        let id = fid.clone();
        c.db.call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT (SELECT count(*) FROM tariff WHERE home = ?1) + (SELECT count(*) FROM tariff_home WHERE home = ?1)",
                    [id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    };
    assert_eq!(rows, 0, "back to the default leaves no row");
    let (_, list) = ask(c, &s, "GET", &f("/changes?limit=1"), None).await;
    let change = &list["entries"][0];
    assert_eq!(
        (change["what"].as_str(), change["subject"]["kind"].as_str()),
        (Some("tariffs.changed"), Some("tariffs"))
    );
    let (st, v) = ask(
        c,
        &s,
        "POST",
        &f(&format!("/changes/{}/undo", change["id"].as_str().unwrap())),
        None,
    )
    .await;
    assert!(st.is_success(), "{v}");
    let (_, v) = ask(c, &s, "GET", &f("/energy/tariffs"), None).await;
    assert_eq!(
        (v["own"].as_bool(), &v["media"]),
        (Some(true), &own["media"]),
        "its own again: {v}"
    );
    let (st, e) = ask(c, &s, "DELETE", "/energy/tariffs", None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
}

/// `PATCH /system`'s energy: a body equal to what `GET /system` shows
/// writes nothing (its daily charge to the fourth decimal); a new price
/// sets today's fixed tariff in place, its day and the others kept; a
/// daily charge sets one, 0 takes it away; with a time-of-use tariff
/// today, `409`.
#[tokio::test]
async fn patch_system_sets_todays_fixed_tariff_in_place() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let tz = lock(&c.model).meta.tz.clone();
    let today = tz.local_day(now_ms());
    let (since, later) = (date(today - 3), date(today + 10));
    let tariffs = |today_price: Json| {
        electricity(json!([
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } },
            { "valid_from": since, "price": today_price, "standing_charge": { "amount": 9, "per": "month" } },
            { "valid_from": later, "price": { "kind": "fixed", "per_unit": 0.4 } },
        ]))
    };
    put(
        c,
        &s,
        "/energy/tariffs",
        tariffs(json!({ "kind": "fixed", "per_unit": 0.25 })),
    )
    .await;
    let shown = 9.0
        / f64::from({
            let (y, m, _) = homesm_base::time::civil_from_days(today);
            homesm_base::time::days_in_month(y, m)
        });
    let (_, sys) = ask(c, &s, "GET", "/system", None).await;
    assert_eq!(sys["energy"]["price_per_kwh"], 0.25, "{sys}");
    assert!(
        close(num(&sys["energy"], "daily_charge"), (shown * 1e6).round() / 1e6),
        "{sys}"
    );
    let changes = |c: Arc<Core>, s: String| async move {
        let (_, l) = ask(&c, &s, "GET", "/changes?limit=200", None).await;
        l["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["what"] == "tariffs.changed")
            .count()
    };
    let before = changes(c.clone(), s.clone()).await;
    let (_, stored) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    // As a settings page sends it back: its daily charge to four decimals.
    let same = json!({ "energy": { "price_per_kwh": 0.25, "currency": "EUR", "daily_charge": (shown * 1e4).round() / 1e4 } });
    let (st, v) = ask(c, &s, "PATCH", "/system", Some(same)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, now) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(now, stored, "nothing written");
    assert_eq!(changes(c.clone(), s.clone()).await, before, "nothing recorded");
    // A new price: today's tariff in place, its monthly fee kept.
    let (st, v) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": 0.27, "currency": "EUR" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["energy"]["price_per_kwh"], 0.27, "{v}");
    let (_, t) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    let list = &t["media"]["electricity"]["tariffs"];
    assert_eq!(list.as_array().map(Vec::len), Some(3), "{t}");
    assert_eq!(
        list[1],
        json!({ "valid_from": since, "price": { "kind": "fixed", "per_unit": 0.27 }, "standing_charge": { "amount": 9.0, "per": "month" } })
    );
    assert_eq!(
        (&list[0], &list[2]),
        (
            &stored["media"]["electricity"]["tariffs"][0],
            &stored["media"]["electricity"]["tariffs"][2]
        )
    );
    assert_eq!(changes(c.clone(), s.clone()).await, before + 1);
    // A daily charge of its own, then none.
    let (_, v) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": 0.27, "currency": "EUR", "daily_charge": 0.5 } })),
    )
    .await;
    assert_eq!(v["energy"]["daily_charge"], 0.5, "{v}");
    let (_, t) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        t["media"]["electricity"]["tariffs"][1]["standing_charge"],
        json!({ "amount": 0.5, "per": "day" })
    );
    let (_, v) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": 0.27, "currency": "EUR", "daily_charge": 0 } })),
    )
    .await;
    assert!(v["energy"].get("daily_charge").is_none(), "{v}");
    // Today's tariff by time of use: the summary has the currency alone, and
    // the simple form is refused.
    put(c, &s, "/energy/tariffs", tariffs(night_and_weekend())).await;
    let (_, sys) = ask(c, &s, "GET", "/system", None).await;
    assert_eq!(sys["energy"], json!({ "currency": "EUR" }), "{sys}");
    let (st, e) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": 0.27, "currency": "EUR" } })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict")),
        "{e}"
    );
}

/// A `home.db` that keeps the electricity price and daily charge in `meta`
/// gets them as the first home's fixed tariff from the start when the core
/// starts, and the two keys go.
#[tokio::test]
async fn the_price_in_meta_becomes_the_first_homes_tariff_at_start() {
    let dir = std::env::temp_dir().join(format!("homesm-tariffs-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("home.db");
    crate::db::upgrade_copy(&path).unwrap();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO meta (key, value) VALUES ('energy', '0.21,EUR'), ('energy_daily', '0.4');",
        )
        .unwrap();
    }
    let core = Core::open(crate::core::Config {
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
    let (t, own) = lock(&core.model).tariffs.of(FIRST_HOME).expect("the tariff");
    assert!(own);
    assert_eq!(*t, fixed(0.21, "EUR", Some(0.4)));
    let keys: i64 = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM meta WHERE key IN ('energy', 'energy_daily')",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(keys, 0, "the keys went");
    drop(core);
    // With tariffs already, the keys go and the tariffs stay as they are.
    let conn = crate::db::home_in_memory().unwrap();
    write(&conn, FIRST_HOME, Some(&fixed(0.3, "DKK", None))).unwrap();
    conn.execute_batch("INSERT INTO meta (key, value) VALUES ('energy', '0.21,EUR');")
        .unwrap();
    fold_meta(&conn, None).unwrap();
    let store = load(&conn).unwrap();
    assert_eq!(*store.of(FIRST_HOME).unwrap().0, fixed(0.3, "DKK", None));
    let left: i64 = conn
        .query_row("SELECT count(*) FROM meta WHERE key = 'energy'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A capacity fee per kW or by steps, exactly one of the two, by one of its
/// three bases, per month (the default) or year, with a least kW billed:
/// each form read and given back as it was set; each fault refused at its
/// field.
#[test]
fn a_capacity_fee_per_kw_or_by_steps() {
    let fee = |c: Json| {
        electricity(
            json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "capacity_fee": c }]),
        )
    };
    for c in [
        json!({ "basis": "top3_hours_month", "per_kw": 4.2 }),
        json!({ "basis": "mean_12_monthly_peaks", "per_kw": 50.0, "per": "year", "min_kw": 2.5 }),
        json!({ "basis": "top3_hours_month", "per": "month", "steps": [
            { "up_to_kw": 2.0, "amount": 83.0 },
            { "up_to_kw": 5.0, "amount": 147.0 },
            { "up_to_kw": null, "amount": 415.0 },
        ] }),
        json!({ "basis": "top_quarter_hour_month", "steps": [{ "up_to_kw": null, "amount": 10.0 }] }),
    ] {
        let t = parse(&fee(c.clone()), false).unwrap_or_else(|e| panic!("{c}: {}", e.message));
        assert_eq!(
            t.version()["media"]["electricity"]["tariffs"][0]["capacity_fee"],
            c,
            "given back as set"
        );
        assert_eq!(parse(&t.version(), true).unwrap(), t, "{c}");
    }
    let at = "/media/electricity/tariffs/0/capacity_fee";
    let steps = json!([{ "up_to_kw": 2, "amount": 83 }, { "up_to_kw": null, "amount": 415 }]);
    let many: Vec<Json> = (1..=21)
        .map(|k| json!({ "up_to_kw": if k == 21 { Json::Null } else { json!(k) }, "amount": k }))
        .collect();
    for (c, field) in [
        (
            json!({ "basis": "top3_hours_month", "per_kw": 4, "steps": steps }),
            "/steps",
        ),
        (json!({ "basis": "top3_hours_month" }), "/per_kw"),
        (json!({ "basis": "top3_days", "per_kw": 4 }), "/basis"),
        (
            json!({ "basis": "top3_hours_month", "per_kw": 4, "per": "day" }),
            "/per",
        ),
        (
            json!({ "basis": "top3_hours_month", "per_kw": 4, "per": "week" }),
            "/per",
        ),
        (
            json!({ "basis": "top3_hours_month", "per_kw": 4, "min_kw": 101 }),
            "/min_kw",
        ),
        (json!({ "basis": "top3_hours_month", "per_kw": -1 }), "/per_kw"),
        (
            json!({ "basis": "top3_hours_month", "per_kw": 4, "cap": 1 }),
            "/cap",
        ),
        (json!({ "basis": "top3_hours_month", "steps": [] }), "/steps"),
        (json!({ "basis": "top3_hours_month", "steps": many }), "/steps"),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 2, "amount": 1 }, { "up_to_kw": 5, "amount": 2 }] }),
            "/steps/1/up_to_kw",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": null, "amount": 1 }, { "up_to_kw": null, "amount": 2 }] }),
            "/steps/0/up_to_kw",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 5, "amount": 1 }, { "up_to_kw": 2, "amount": 2 }, { "up_to_kw": null, "amount": 3 }] }),
            "/steps/1/up_to_kw",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 0, "amount": 1 }, { "up_to_kw": null, "amount": 3 }] }),
            "/steps/0/up_to_kw",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 2, "amount": -1 }, { "up_to_kw": null, "amount": 3 }] }),
            "/steps/0/amount",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 2 }, { "up_to_kw": null, "amount": 3 }] }),
            "/steps/0/amount",
        ),
        (
            json!({ "basis": "top3_hours_month", "steps": [{ "up_to_kw": 2, "amount": 1, "from_kw": 0 }, { "up_to_kw": null, "amount": 3 }] }),
            "/steps/0/from_kw",
        ),
    ] {
        let e = parse(&fee(c.clone()), false).expect_err("refused");
        assert_eq!(
            e.field.as_deref(),
            Some(format!("{at}{field}").as_str()),
            "{c}: {}",
            e.message
        );
    }
}

/// Through the API: a stepped fee with its least kW, per year, set with
/// `PUT` and given back by `GET` as it was set.
#[tokio::test]
async fn a_stepped_capacity_fee_is_set_and_read_back() {
    let h = home().await;
    let (s, _) = plug_home(&h, at("2026-10-20T09:00:00Z"), 1).await;
    let c = &h.core;
    let fee = json!({ "basis": "top3_hours_month", "per": "year", "min_kw": 2.0, "steps": [
        { "up_to_kw": 2.0, "amount": 996.0 }, { "up_to_kw": null, "amount": 1764.0 },
    ] });
    let v = put(
        c,
        &s,
        "/energy/tariffs",
        electricity(json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 }, "capacity_fee": fee }])),
    )
    .await;
    assert_eq!(
        v["media"]["electricity"]["tariffs"][0]["capacity_fee"], fee,
        "{v}"
    );
    let (_, v) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        v["media"]["electricity"]["tariffs"][0]["capacity_fee"], fee,
        "{v}"
    );
}

/// A device a stored tariff names validates when the tariffs are sent back,
/// whatever its module announces now (here: no price on its part `now`); a
/// tariff naming another device without a price is still refused.
#[tokio::test]
async fn a_put_of_what_get_gave_validates_whatever_the_module_says_now() {
    let h = home().await;
    let (s, plug) = plug_home(&h, at("2026-10-20T09:00:00Z"), 1).await;
    let c = &h.core;
    c.module_devices(MODULE, vec![price_device("prices")], false);
    let prices = id_of(c, "prices");
    put(
        c,
        &s,
        "/energy/tariffs",
        electricity(
            json!([{ "valid_from": null, "price": { "kind": "device", "device": prices, "fallback": 0.3 } }]),
        ),
    )
    .await;
    // Announced again with its part `now` gone.
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "prices",
                vec![Identifier::new("zigbee_ieee", "prices")],
                Availability::Online,
                vec![Part::new("main", vec![PartCapability::new("onoff")])],
            )
            .kind("power_grid")
            .model("Test"),
        ],
        false,
    );
    assert!(
        lock(&c.model).devices[&prices]
            .part_capability("now", "electricity_price")
            .is_none()
    );
    let (_, got) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    let back = json!({ "currency": got["currency"], "media": got["media"] });
    let (st, v) = ask(c, &s, "PUT", "/energy/tariffs", Some(back)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, e) = ask(
        c,
        &s,
        "PUT",
        "/energy/tariffs",
        Some(electricity(
            json!([{ "valid_from": null, "price": { "kind": "device", "device": plug, "fallback": 0.3 } }]),
        )),
    )
    .await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("/media/electricity/tariffs/0/price/device")
        ),
        "{e}"
    );
}

/// With a device tariff in force today, `GET /system` shows its fallback as
/// the home's price, and `PATCH /system` sets that fallback in place, its
/// device, formula and day kept; the same body again writes nothing.
#[tokio::test]
async fn the_simple_form_sets_a_device_tariff_s_fallback() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(MODULE, vec![price_device("prices")], true);
    let prices = id_of(c, "prices");
    put(
        c,
        &s,
        "/energy/tariffs",
        electricity(json!([{ "valid_from": null, "price": {
            "kind": "device", "device": prices, "factor": 2, "fallback": 0.3 },
            "standing_charge": { "amount": 0.5, "per": "day" } }])),
    )
    .await;
    let (_, sys) = ask(c, &s, "GET", "/system", None).await;
    assert_eq!(
        sys["energy"],
        json!({ "currency": "EUR", "price_per_kwh": 0.3, "daily_charge": 0.5 }),
        "{sys}"
    );
    let body = json!({ "energy": { "price_per_kwh": 0.35, "currency": "EUR" } });
    let (st, v) = ask(c, &s, "PATCH", "/system", Some(body.clone())).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["energy"]["price_per_kwh"], 0.35, "{v}");
    let (_, t) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        t["media"]["electricity"]["tariffs"][0]["price"],
        json!({ "kind": "device", "device": prices, "factor": 2.0, "surcharge": 0.0, "vat": 0.0, "fallback": 0.35 }),
        "{t}"
    );
    let count = |c: Arc<Core>| async move {
        c.db.call(|dbs| {
            dbs.home
                .query_row(
                    "SELECT count(*) FROM change WHERE what = 'tariffs.changed'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    };
    let before = count(c.clone()).await;
    let (st, _) = ask(c, &s, "PATCH", "/system", Some(body)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(count(c.clone()).await, before, "unchanged: nothing written");
}

/// A price device removed while a `PATCH /system` waits on its
/// transaction: the removal's fallback comes after the `PATCH`, so the
/// model and `home.db` agree, keep the `PATCH`'s price, and name no device
/// that is not there.
#[tokio::test]
async fn a_device_removed_during_a_patch_leaves_no_tariff_naming_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    c.module_devices(MODULE, vec![price_device("prices")], true);
    let prices = id_of(c, "prices");
    let today = lock(&c.model).meta.tz.local_day(now_ms());
    put(
        c,
        &s,
        "/energy/tariffs",
        electricity(json!([
            { "valid_from": null, "price": { "kind": "device", "device": prices, "fallback": 0.3 } },
            { "valid_from": date(today - 3), "price": { "kind": "fixed", "per_unit": 0.2 } },
        ])),
    )
    .await;
    let (release, held) = hold_db(c).await;
    let patch = {
        let (c, s) = (c.clone(), s.clone());
        tokio::spawn(async move {
            ask(
                &c,
                &s,
                "PATCH",
                "/system",
                Some(json!({ "energy": { "price_per_kwh": 0.27, "currency": "EUR" } })),
            )
            .await
        })
    };
    settle().await;
    c.forget_device(&prices);
    settle().await;
    release.send(()).unwrap();
    held.await.unwrap();
    let (st, v) = patch.await.unwrap();
    assert_eq!(st, StatusCode::OK, "{v}");
    let named = |c: &Core| {
        lock(&c.model)
            .tariffs
            .of(FIRST_HOME)
            .map(|(t, _)| devices_of(&t))
            .unwrap_or_default()
    };
    for _ in 0..200 {
        if named(c).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(named(c).is_empty(), "the model names the removed device");
    let model = lock(&c.model).tariffs.of(FIRST_HOME).unwrap().0.version();
    let stored = c.db.call(|dbs| Ok(snap(&dbs.home, FIRST_HOME))).await.unwrap();
    assert_eq!(stored.as_ref(), Some(&model), "home.db as the model");
    assert_eq!(
        model["media"]["electricity"]["tariffs"],
        json!([
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.3 } },
            { "valid_from": date(today - 3), "price": { "kind": "fixed", "per_unit": 0.27 } },
        ]),
        "the fallback and the PATCH's price: {model}"
    );
}

/// `PATCH /system`'s simple form takes a price below 0, as every price, and
/// `GET /system` shows it back; past −100,000 it is refused.
#[tokio::test]
async fn patch_system_takes_a_negative_price() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (st, v) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": -0.02, "currency": "EUR" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, sys) = ask(c, &s, "GET", "/system", None).await;
    assert_eq!(sys["energy"]["price_per_kwh"], -0.02, "{sys}");
    let (st, e) = ask(
        c,
        &s,
        "PATCH",
        "/system",
        Some(json!({ "energy": { "price_per_kwh": -100_001, "currency": "EUR" } })),
    )
    .await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/energy/price_per_kwh"))
    );
}

/// `PATCH /system`'s price and a `PUT /energy/tariffs` sent while it waits
/// for the database: the `PUT` comes after it, never written over with the
/// copy the `PATCH` read before it; the settings and the tariffs of the
/// `PATCH` are written together, each recorded.
#[tokio::test]
async fn patch_system_never_writes_over_a_put_with_an_old_copy() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let fixed_at =
        |x: f64| electricity(json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": x } }]));
    put(c, &s, "/energy/tariffs", fixed_at(0.2)).await;
    let (release, held) = hold_db(c).await;
    let patch = {
        let (c, s) = (c.clone(), s.clone());
        tokio::spawn(async move {
            ask(
                &c,
                &s,
                "PATCH",
                "/system",
                Some(json!({ "name": "Our place", "energy": { "price_per_kwh": 0.27, "currency": "EUR" } })),
            )
            .await
        })
    };
    settle().await;
    let later = fixed_at(0.4);
    let put = {
        let (c, s, body) = (c.clone(), s.clone(), later.clone());
        tokio::spawn(async move { ask(&c, &s, "PUT", "/energy/tariffs", Some(body)).await })
    };
    settle().await;
    release.send(()).unwrap();
    held.await.unwrap();
    let (st, v) = patch.await.unwrap();
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = put.await.unwrap();
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, now) = ask(c, &s, "GET", "/energy/tariffs", None).await;
    assert_eq!(now["media"], later["media"], "the PUT, sent last, holds: {now}");
    let stored =
        c.db.call(|dbs| Ok(snap(&dbs.home, FIRST_HOME)))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(stored["media"], later["media"]);
    let (_, list) = ask(c, &s, "GET", "/changes?limit=3", None).await;
    let what: Vec<&str> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["what"].as_str())
        .collect();
    assert_eq!(
        what,
        ["tariffs.changed", "tariffs.changed", "system.changed"],
        "{list}"
    );
}

/// A home priced by its price device before tariffs (`meta.energy` in
/// euros and a device of the home that gives the price in euros) gets, at
/// start, a device tariff by that device, the old price its fallback, with
/// the old daily charge, so `GET /energy` answers as the core before
/// tariffs (`256258cc`) did: each hour at the device's price, the daily
/// charge for the day. A flat without a price device gets a fixed tariff of
/// its own at the old price, as it was priced.
#[tokio::test]
async fn the_fold_keeps_a_home_priced_by_its_price_device() {
    let h = home().await;
    let t0 = at("2026-10-20T09:00:00Z");
    let (s, _) = plug_home(&h, t0, 3).await;
    let c = &h.core;
    c.module_devices(MODULE, vec![price_device("prices")], false);
    let prices = id_of(c, "prices");
    c.module_readings(
        MODULE,
        vec![
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "price",
                Data::Number(0.05),
                t0,
            ),
            reading_of(
                "prices",
                "now",
                "electricity_price",
                "currency",
                Data::Text("EUR".into()),
                t0,
            ),
        ],
    );
    c.flush(true).await;
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    // As the core before tariffs kept it: the price in meta, no tariffs.
    c.db.call(|dbs| {
        dbs.home
            .execute_batch(
                "DELETE FROM tariff; DELETE FROM tariff_home;
                 INSERT INTO meta (key, value) VALUES ('energy', '0.3,EUR'), ('energy_daily', '0.5');",
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let again = Core::open(crate::core::Config {
        data_dir: h.dir.clone(),
        runtime_dir: h.dir.join("run"),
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
        let m = lock(&again.model);
        let (t, own) = m.tariffs.of(FIRST_HOME).expect("the first home's");
        assert!(own);
        assert_eq!(*t, super::device(&prices, 0.3, "EUR", Some(0.5)));
        let (t, own) = m.tariffs.of(&fid).expect("the flat's");
        assert!(own, "the flat had no price device: a fixed tariff of its own");
        assert_eq!(*t, fixed(0.3, "EUR", Some(0.5)));
    }
    // The answer before tariffs: 0.1 kWh an hour at 0.05 (the device's
    // price, held for the hours after it), and the day's charge.
    let s2 = session(&again, &id_of_person(&again, "amy"));
    let q = format!("from={}&to={}", format_rfc3339(t0), format_rfc3339(t0 + 3 * HOUR));
    let a = energy(&again, &s2, &q).await;
    assert_eq!(
        (a["price"].as_str(), a["price_device"].as_str()),
        (Some("hourly"), Some(prices.as_str())),
        "{a}"
    );
    assert!(close(num(&a, "energy_cost"), 0.3 * 0.05), "{a}");
    assert!(close(num(&a, "fixed_cost"), 0.5), "{a}");
    assert!(close(num(&a, "cost"), 0.3 * 0.05 + 0.5), "{a}");
    assert_eq!(a["fixed_price_hours"], 0, "{a}");
}

/// A person's id by their user name.
fn id_of_person(core: &Core, user: &str) -> String {
    lock(&core.model)
        .people
        .values()
        .find(|p| p.user.as_deref() == Some(user))
        .map(|p| p.id.clone())
        .unwrap_or_default()
}

/// Every zone of the online module's price feed has a preset, each with its
/// VAT, its date and its source; a surcharge is the sum of its parts, each
/// with its period and source, or null with none.
#[tokio::test]
async fn the_presets_name_every_zone_with_its_sources() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (st, list) = ask(c, &s, "GET", "/energy/tariffs/presets", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let list = list.as_array().unwrap();
    let zones: Vec<&str> = list.iter().filter_map(|p| p["zone"].as_str()).collect();
    assert_eq!(
        zones,
        [
            "AT", "BE", "CH", "CZ", "DE-LU", "DK1", "DK2", "FR", "HU", "IT-North", "NL", "NO2", "PL", "SE4",
            "SI"
        ]
    );
    for p in list {
        assert!(p["vat"].as_f64().is_some_and(|v| v > 0.0 && v < 30.0), "{p}");
        assert_eq!(p["as_of"], "2026-11-28", "{p}");
        assert!(
            p["source"].as_str().is_some_and(|u| u.starts_with("https://")),
            "{p}"
        );
        assert!(p["currency"].as_str().is_some_and(currency), "{p}");
        let parts = p["components"].as_array().unwrap();
        match p["surcharge"].as_f64() {
            None => assert!(p["surcharge"].is_null() && parts.is_empty(), "{p}"),
            Some(x) => {
                let sum: f64 = parts.iter().map(|c| num(c, "per_kwh")).sum();
                assert!((x - sum).abs() < 5e-5, "{p}");
                assert!(
                    parts.iter().all(
                        |c| c["source"].as_str().is_some_and(|u| u.starts_with("https://"))
                            && c["period"].as_str().is_some()
                    ),
                    "{p}"
                );
            }
        }
    }
}

/// A flat's tariffs go with its move-out: it is on the installation's
/// default again.
#[tokio::test]
async fn a_flats_move_out_takes_its_tariffs() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let (st, i) = ask(
        c,
        &s,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{i}");
    put(
        c,
        &s,
        "/energy/tariffs",
        electricity(json!([{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } }])),
    )
    .await;
    let (st, flat) = ask(
        c,
        &s,
        "POST",
        "/installation/homes",
        Some(json!({ "name": "Flat 1", "kind": "residence" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{flat}");
    let fid = flat["id"].as_str().unwrap().to_owned();
    // Energy on in the home added (energy/switch.rs).
    crate::api::tests::energy_on(c, &fid).await;
    let (st, inv) = ask(
        c,
        &s,
        "POST",
        &format!("/installation/homes/{fid}/invitations"),
        Some(json!({ "name": "Rita" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{inv}");
    let a = call(
        c,
        As::Nobody,
        Some("192.168.1.30"),
        "POST",
        "/invitations/accept",
        Some(json!({ "code": inv["code"], "user": "rita", "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::CREATED, "{}", a.json);
    let sr = a.cookie.unwrap();
    let (_, v) = ask(c, &sr, "GET", "/energy/tariffs", None).await;
    assert_eq!(
        (v["own"].as_bool(), v["currency"].as_str()),
        (Some(false), Some("EUR")),
        "a new flat on the default: {v}"
    );
    let v = put(
        c,
        &sr,
        "/energy/tariffs",
        json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.31 } }] } } }),
    )
    .await;
    assert_eq!(v["own"], true, "{v}");
    let (st, op) = ask(c, &sr, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let id = op["id"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        if lock(&c.ops).get(&id).is_some_and(|o| o.is_final()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!lock(&c.model).tariffs.own(&fid), "the model's are gone");
    let (_, v) = ask(c, &s, "GET", &format!("/homes/{fid}/api/energy/tariffs"), None).await;
    assert_eq!(
        (
            v["own"].as_bool(),
            &v["media"]["electricity"]["tariffs"][0]["price"]["per_unit"]
        ),
        (Some(false), &json!(0.2)),
        "{v}"
    );
    let id2 = fid.clone();
    let rows: i64 = c
        .db
        .call(move |dbs| {
            dbs.home
                .query_row(
                    "SELECT (SELECT count(*) FROM tariff WHERE home = ?1) + (SELECT count(*) FROM tariff_home WHERE home = ?1)",
                    [id2],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
