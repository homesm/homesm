//! The home's balance (energy/balance.rs, docs/contracts/api.md, "Sun,
//! battery and flows"): flows that match the measured streams in an hour
//! with both drawn and returned; a battery charged from the grid at night
//! and discharged in the evening; a hybrid inverter counted once; losses
//! without a capacity only between two moments at the same level a week
//! apart; 5-minute steps against hourly steps; a negative price; who may not
//! see the grid part; the ratios with no production and with no battery.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::tests::fits_the_contract;
use crate::energy::{Counted, Hourly, Hours, How, Work, answer, days_of, tariffs};
use crate::history::StatRow;
use crate::model::Rights;

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn wh(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

/// Within the answer's rounding.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.051
}

/// A part's 5-minute steps as the balance reads them, from its energy each
/// step into it and out of it: each step listed a row, with a reading of its
/// own where `read` says so.
fn part_steps(m: &BTreeMap<i64, (f64, f64)>, read: impl Fn(i64) -> bool) -> PartSteps {
    let mut hours: BTreeMap<i64, HourSteps> = BTreeMap::new();
    for (&t, &(i, o)) in m {
        let s = hours.entry(roles::hour_of(t)).or_default();
        for (way, x) in [(0, i), (1, o)] {
            let n = Some(i64::from(read(t)));
            s.put(
                way,
                &StatRow {
                    start: t,
                    sum: Some(x),
                    n,
                    ..StatRow::default()
                },
            );
        }
    }
    hours.into_iter().collect()
}

/// Each part's 5-minute steps, as the balance reads them (a reading in each)
/// and as `GET /energy` nets the grid by them.
fn stepped(w: &mut Work, maps: Vec<BTreeMap<i64, (f64, f64)>>) {
    w.balance.steps = maps
        .iter()
        .enumerate()
        .map(|(k, m)| (k, part_steps(m, |_| true)))
        .collect();
    w.steps = maps;
}

/// A part of `role` counted by a meter, its values into it and out of it
/// `value` and `value + 1`.
fn part(device: &str, role: Role, value: i64) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value: Some(value),
        out: Some(value + 1),
        how: How::Meter,
        counts: None,
        since: 0,
        role,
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

fn hours(list: &[(i64, f64)]) -> Hours {
    list.iter().map(|(h, e)| (*h, (*e, None))).collect()
}

/// A battery's capacity and levels, each hour's last by the hour's start.
fn levels(capacity: Option<f64>, before: Option<f64>, hours: &[(i64, f32)]) -> Levels {
    Levels {
        capacity,
        before,
        hours: Series::of(hours),
        ..Levels::default()
    }
}

/// A device's hourly prices `by` (UTC), at 0.25 for an hour it gives none.
fn hourly_prices(by: BTreeMap<i64, f64>) -> Option<tariffs::Pricing> {
    tariffs::Pricing::new(&tariffs::device("d_price", 0.25, "EUR", None), TimeZone::utc()).map(|mut p| {
        p.set_device("d_price".into(), Some(Hourly { by, carried: None }));
        p
    })
}

/// What `answer` is worked out from for `days` days from `from`, each part
/// with its energy each hour into it and out of it, at a fixed price.
fn work(from: i64, days: i64, parts: Vec<(Counted, Hours, Hours)>) -> Work {
    let tz = TimeZone::utc();
    let to = from + days * DAY;
    let (parts, outs): (Vec<(Counted, Hours)>, Vec<Hours>) =
        parts.into_iter().map(|(c, i, o)| ((c, i), o)).unzip();
    Work {
        from,
        to,
        days: days_of(&tz, from, to, to).unwrap(),
        pricing: tariffs::Pricing::new(&tariffs::fixed(0.25, "EUR", None), tz.clone()),
        parts,
        outs,
        now: to,
        ..Default::default()
    }
}

/// The flow from `from` to `to` in the answer, 0 when it is not listed.
fn flow(a: &Json, from: &str, to: &str) -> f64 {
    a["flows"]
        .as_array()
        .and_then(|l| l.iter().find(|f| f["from"] == from && f["to"] == to))
        .map_or(0.0, |f| wh(f, "wh"))
}

/// One step's flows: returned from the sun first, then the battery;
/// charging from the sun first, then the grid; a step below zero (the
/// meters out of step) gives no flow below zero, and what no source covers
/// is said apart. The same rules hold for watts now.
#[test]
fn a_step_splits_by_the_rules() {
    let s = split(&Step {
        drawn: 500.0,
        returned: 700.0,
        produced: 600.0,
        charged: 300.0,
        discharged: 200.0,
        from_car: 50.0,
    });
    assert_eq!(
        (s.sun_grid, s.battery_grid, s.sun_battery, s.grid_battery),
        (600.0, 100.0, 0.0, 300.0)
    );
    assert_eq!(
        (s.sun_home, s.battery_home, s.grid_home, s.car_home),
        (0.0, 100.0, 200.0, 50.0)
    );
    assert_eq!((s.home, s.home_in(), s.unplaced()), (350.0, 350.0, 0.0));
    // Returned with no sun and no battery: placed nowhere, and what reaches
    // the home no more than its use.
    let s = split(&Step {
        drawn: 500.0,
        returned: 100.0,
        ..Step::default()
    });
    assert_eq!((s.grid_home, s.home, s.unplaced_returned), (400.0, 400.0, 100.0));
    let s = split(&Step {
        produced: 100.0,
        drawn: 50.0,
        charged: 300.0,
        ..Step::default()
    });
    assert_eq!(
        (
            s.sun_battery,
            s.grid_battery,
            s.unplaced_charged,
            s.home,
            s.disagree
        ),
        (100.0, 50.0, 150.0, 0.0, 150.0)
    );
    // Watts now: 3 kW of sun, 1 kW into the battery, 0.5 kW returned.
    let s = split(&Step {
        produced: 3000.0,
        charged: 1000.0,
        returned: 500.0,
        ..Step::default()
    });
    assert_eq!(
        (s.sun_grid, s.sun_battery, s.sun_home, s.home),
        (500.0, 1000.0, 1500.0, 1500.0)
    );
}

/// An hour with both drawn and returned: the flows stand on the measured
/// streams, each source's flows adding up to what it gave and the home's to
/// its use; the sun's figures, the ratios and each day's and hour's streams.
#[test]
fn flows_match_the_measured_streams_in_an_hour_with_drawn_and_returned() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let a = answer(&work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h, 1200.0)]),
                hours(&[(h, 1800.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
        ],
    ));
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 2400.0), "{a}");
    assert!(near(flow(&a, "grid", "home"), 1200.0), "{a}");
    assert!(near(flow(&a, "sun", "home"), 1200.0), "{a}");
    assert!(near(flow(&a, "sun", "grid"), 1800.0), "{a}");
    assert_eq!(a["flows"].as_array().map(Vec::len), Some(3), "{a}");
    let s = &a["solar"];
    assert!(
        near(wh(s, "produced_wh"), 3000.0)
            && near(wh(s, "direct_wh"), 1200.0)
            && near(wh(s, "returned_wh"), 1800.0)
            && near(wh(s, "to_battery_wh"), 0.0)
            && near(wh(s, "used_wh"), 1200.0),
        "{a}"
    );
    // The sun used at home at the hour's price: 1.2 kWh at 0.25.
    assert!(near(wh(s, "saved"), 0.3), "{a}");
    assert_eq!(
        s["parts"],
        json!([{ "device": "d_inverter", "part": "main" }]),
        "{a}"
    );
    // With production and no battery.
    let r = &a["ratios"];
    assert!(
        near(wh(r, "self_sufficiency"), 0.5)
            && near(wh(r, "self_sufficiency_gross"), 0.5)
            && near(wh(r, "self_consumption"), 0.4),
        "{a}"
    );
    assert!(
        a.get("battery").is_none() && a.get("chargers").is_none() && a.get("co2").is_none(),
        "{a}"
    );
    let day = &a["days"][0];
    assert!(
        near(wh(day, "produced_wh"), 3000.0) && near(wh(day, "home_wh"), 2400.0),
        "{a}"
    );
    assert!(day.get("charged_wh").is_none(), "no battery, no charged: {a}");
    let noon = &a["hours"][12];
    assert!(
        near(wh(noon, "produced_wh"), 3000.0) && near(wh(noon, "home_wh"), 2400.0),
        "{a}"
    );
}

/// A battery charged from the grid at night at 0.10 and discharged in the
/// evening at 0.40: its mix holds no sun and costs the night's price, its
/// losses (charged − discharged − the stored change) take their share of
/// the cost and CO₂, the home's CO₂ is what was drawn, counted once, and a
/// car charged in the evening is priced by what the home's energy then was.
#[test]
fn a_battery_charged_from_the_grid_at_night_and_discharged_in_the_evening() {
    let from = at("2026-06-15T00:00:00Z");
    let (night, noon, evening) = (
        at("2026-06-15T02:00:00Z"),
        at("2026-06-15T12:00:00Z"),
        at("2026-06-15T19:00:00Z"),
    );
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(night, 3200.0), (noon, 100.0), (evening, 300.0)]),
                Hours::new(),
            ),
            (
                part("d_battery", Role::Battery, 3),
                hours(&[(night, 3000.0)]),
                hours(&[(evening, 2700.0)]),
            ),
            (
                part("d_car", Role::Charger, 5),
                hours(&[(evening, 1000.0)]),
                Hours::new(),
            ),
        ],
    );
    w.pricing = hourly_prices([(night, 0.10), (noon, 0.25), (evening, 0.40)].into());
    w.balance = Read {
        batteries: vec![(
            1,
            levels(Some(10_000.0), Some(0.0), &[(night, 30.0), (evening, 2.0)]),
        )],
        carbon: Some(("d_carbon".into(), true)),
        intensity: Series::of(&[(night, 100.0), (evening, 400.0)]),
        ..Read::default()
    };
    let a = answer(&w);
    fits_the_contract(&a);
    let b = &a["battery"];
    assert!(
        near(wh(b, "charged_wh"), 3000.0)
            && near(wh(b, "discharged_wh"), 2700.0)
            && near(wh(b, "from_grid_wh"), 3000.0)
            && near(wh(b, "from_sun_wh"), 0.0)
            && near(wh(b, "to_home_wh"), 2700.0)
            && near(wh(b, "to_grid_wh"), 0.0),
        "{a}"
    );
    assert!(
        near(wh(b, "level_start"), 0.0)
            && near(wh(b, "level_end"), 2.0)
            && near(wh(b, "capacity_wh"), 10_000.0)
            && near(wh(b, "stored_change_wh"), 200.0),
        "{a}"
    );
    assert!(near(wh(b, "losses_wh"), 100.0), "{a}");
    assert_eq!(b["losses_approximate"], false, "{a}");
    assert!(
        near(wh(b, "losses_cost"), 0.01) && near(wh(b, "losses_co2_g"), 10.0),
        "{a}"
    );
    let mix = &b["mix"];
    assert!(
        near(wh(mix, "solar_share"), 0.0)
            && near(wh(mix, "cost_per_kwh"), 0.1)
            && near(wh(mix, "co2_g_per_kwh"), 100.0),
        "{a}"
    );
    assert!(near(flow(&a, "grid", "battery"), 3000.0), "{a}");
    assert!(near(flow(&a, "grid", "home"), 600.0), "{a}");
    assert!(near(flow(&a, "battery", "home"), 2700.0), "{a}");
    // Drawn at each hour's intensity, once: 3.2 kWh at 100 and 0.3 at 400;
    // the noon hour drew with no intensity.
    let co2 = &a["co2"];
    assert!(near(wh(co2, "g"), 440.0), "{a}");
    assert_eq!(
        (co2["hours_missing"].clone(), co2["source"].clone()),
        (json!(1), json!("d_carbon")),
        "{a}"
    );
    // The car's evening kWh: a tenth from the grid at 0.40, nine tenths from
    // the battery at its 0.10; its CO₂ likewise. No solar part: no share.
    let car = &a["chargers"][0];
    assert!(
        near(wh(car, "wh"), 1000.0) && near(wh(car, "cost"), 0.13) && near(wh(car, "co2_g"), 130.0),
        "{a}"
    );
    assert!(
        car.get("solar_share").is_none() && a.get("ratios").is_none() && a.get("solar").is_none(),
        "{a}"
    );
    let day = &a["days"][0];
    assert!(
        near(wh(day, "charged_wh"), 3000.0)
            && near(wh(day, "discharged_wh"), 2700.0)
            && near(wh(day, "home_wh"), 3300.0)
            && day.get("produced_wh").is_none(),
        "{a}"
    );
}

/// Losses without a capacity: only between the period's earliest and latest
/// moments at the same level at least a week apart, marked approximate; none
/// in a shorter period.
#[test]
fn losses_without_a_capacity_only_between_moments_a_week_apart() {
    let from = at("2026-06-01T00:00:00Z");
    let t = |d: i64, h: i64| from + d * DAY + h * HOUR;
    let parts = || {
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(t(1, 10), 5000.0), (t(9, 10), 1000.0)]),
                Hours::new(),
            ),
            (
                part("d_battery", Role::Battery, 3),
                hours(&[(t(1, 10), 5000.0), (t(9, 10), 1000.0)]),
                hours(&[(t(2, 20), 4500.0)]),
            ),
        ]
    };
    let levels = levels(
        None,
        Some(50.0),
        &[
            (t(0, 6), 60.0),
            (t(3, 0), 30.0),
            (t(8, 12), 50.2),
            (t(9, 11), 70.0),
        ],
    );
    let mut w = work(from, 10, parts());
    w.balance.batteries = vec![(1, levels.clone())];
    let a = answer(&w);
    fits_the_contract(&a);
    let b = &a["battery"];
    // From the start (50 %) to the end of 8 days and 13 hours (50 %): 5 kWh
    // in, 4.5 kWh out; the charge on the ninth day after it is not counted.
    assert!(near(wh(b, "losses_wh"), 500.0), "{a}");
    assert_eq!(b["losses_approximate"], true, "{a}");
    assert!(
        b.get("capacity_wh").is_none() && b.get("stored_change_wh").is_none(),
        "{a}"
    );
    // Five days hold no two such moments.
    let mut w = work(from, 5, parts());
    w.balance.batteries = vec![(1, levels)];
    let a = answer(&w);
    assert!(a["battery"].get("losses_wh").is_none(), "{a}");
}

/// The same hour by 5-minute step and by the hour: the sun returned in the
/// first half while the home drew and the battery charged in the second.
/// By step the battery charged from the grid; by the hour, from the sun:
/// the flows differ, and the hourly answer is right in total.
#[test]
fn five_minute_steps_against_hourly_steps() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let parts = || {
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h, 1800.0)]),
                hours(&[(h, 1800.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(h, 600.0)]),
                Hours::new(),
            ),
        ]
    };
    let halves = |first: (f64, f64), second: (f64, f64)| -> BTreeMap<i64, (f64, f64)> {
        (0..12)
            .map(|i| (h + i * 5 * MINUTE, if i < 6 { first } else { second }))
            .collect()
    };
    let hourly = answer(&work(from, 1, parts()));
    let mut w = work(from, 1, parts());
    stepped(
        &mut w,
        vec![
            halves((0.0, 300.0), (300.0, 0.0)),
            halves((0.0, 500.0), (0.0, 0.0)),
            halves((0.0, 0.0), (100.0, 0.0)),
        ],
    );
    let stepped = answer(&w);
    fits_the_contract(&stepped);
    for a in [&hourly, &stepped] {
        assert!(near(wh(&a["home"], "wh"), 2400.0), "{a}");
        let into_home: f64 = ["grid", "sun", "battery"]
            .iter()
            .map(|s| flow(a, s, "home"))
            .sum();
        assert!(near(into_home, 2400.0), "{a}");
        assert!(near(flow(a, "sun", "grid"), 1800.0), "{a}");
    }
    assert!(
        near(flow(&hourly, "sun", "battery"), 600.0) && near(flow(&hourly, "grid", "battery"), 0.0),
        "{hourly}"
    );
    assert!(
        near(flow(&stepped, "grid", "battery"), 600.0) && near(flow(&stepped, "sun", "battery"), 0.0),
        "{stepped}"
    );
    assert!(near(flow(&stepped, "sun", "home"), 1200.0) && near(flow(&stepped, "grid", "home"), 1200.0));
    assert!(
        near(wh(&hourly["battery"]["mix"], "solar_share"), 1.0),
        "{hourly}"
    );
    assert!(
        near(wh(&stepped["battery"]["mix"], "solar_share"), 0.0),
        "{stepped}"
    );
}

/// A negative price: the sun used at home in an hour at −0.05 saved less
/// than nothing, and the battery charged from the grid at it holds energy
/// that cost less than nothing.
#[test]
fn a_negative_price_hour() {
    let from = at("2026-06-15T00:00:00Z");
    let (h1, h2) = (at("2026-06-15T13:00:00Z"), at("2026-06-15T14:00:00Z"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h2, 1000.0)]),
                hours(&[(h1, 500.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h1, 2000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(h2, 1000.0)]),
                Hours::new(),
            ),
        ],
    );
    w.pricing = hourly_prices([(h1, -0.05), (h2, -0.05)].into());
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(near(wh(&a["solar"], "saved"), -0.075), "{a}");
    assert!(near(wh(&a["battery"]["mix"], "cost_per_kwh"), -0.05), "{a}");
    assert!(near(wh(&a["grid"], "cost"), -0.05), "{a}");
}

/// Decision 25: someone who may not see the grid part gets none of the
/// home's balance. In a home with no grid part, someone who may see a solar
/// part gets what it produced alone.
#[test]
fn who_may_not_see_the_grid_part_gets_none_of_it() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut grid = part("d_grid", Role::Grid, 1);
    grid.visible = false;
    let solar = || {
        (
            part("d_inverter", Role::Solar, 3),
            Hours::new(),
            hours(&[(h, 3000.0)]),
        )
    };
    let mut w = work(
        from,
        1,
        vec![(grid, hours(&[(h, 1000.0)]), hours(&[(h, 1500.0)])), solar()],
    );
    w.balance.carbon = Some(("d_carbon".into(), true));
    let a = answer(&w);
    for k in [
        "grid", "home", "solar", "battery", "chargers", "flows", "ratios", "co2",
    ] {
        assert!(a.get(k).is_none(), "{k}: {a}");
    }
    assert!(a["days"][0].get("produced_wh").is_none(), "{a}");
    // No grid part: the sun's production alone.
    let mut hidden = part("d_battery", Role::Battery, 5);
    hidden.visible = false;
    let a = answer(&work(
        from,
        1,
        vec![solar(), (hidden, hours(&[(h, 500.0)]), Hours::new())],
    ));
    fits_the_contract(&a);
    assert_eq!(
        a["solar"],
        json!({ "produced_wh": 3000.0, "parts": [{ "device": "d_inverter", "part": "main" }] }),
        "{a}"
    );
    assert!(near(wh(&a["days"][0], "produced_wh"), 3000.0), "{a}");
    assert!(
        a.get("battery").is_none() && a.get("flows").is_none() && a.get("ratios").is_none(),
        "{a}"
    );
}

/// Ratios with no production: self-consumption, whose divisor is 0, is
/// left out; the share of home use from the sun is 0.
#[test]
fn ratios_with_no_production() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let a = answer(&work(
        from,
        1,
        vec![
            (part("d_grid", Role::Grid, 1), hours(&[(h, 1000.0)]), Hours::new()),
            (part("d_inverter", Role::Solar, 3), Hours::new(), Hours::new()),
        ],
    ));
    fits_the_contract(&a);
    let r = &a["ratios"];
    assert!(r.get("self_consumption").is_none(), "{a}");
    assert!(
        near(wh(r, "self_sufficiency"), 0.0) && near(wh(r, "self_sufficiency_gross"), 0.0),
        "{a}"
    );
    assert!(near(wh(&a["solar"], "produced_wh"), 0.0), "{a}");
}

/// A day's losses come out of the mix at the day's end, in proportion: a
/// mix of sun and grid keeps its shares and its cost per kWh, the losses
/// take their share of its cost and CO₂, and the next day starts from what
/// is left.
#[test]
fn a_days_losses_leave_the_mix_its_shares() {
    let h = at("2026-06-15T12:00:00Z");
    let input = vec![HourIn {
        shared: 0.0,
        shared_price: 0.0,
        start: h,
        steps: vec![Step {
            produced: 1000.0,
            drawn: 2000.0,
            charged: 2000.0,
            ..Step::default()
        }],
        price: Some(0.3),
        intensity: Some(200.0),
    }];
    let r = run(
        &input,
        Mix::default(),
        &[Loss {
            at: h + 12 * HOUR,
            lost: Lost::Wh(200.0),
        }],
    );
    let m = r.mix_end;
    assert!((m.stored() - 1800.0).abs() < 1e-9, "{m:?}");
    assert!((m.solar_share().unwrap_or(0.0) - 0.5).abs() < 1e-9, "{m:?}");
    assert!((m.cost_per_kwh().unwrap_or(0.0) - 0.15).abs() < 1e-9, "{m:?}");
    assert!((m.co2_per_kwh().unwrap_or(0.0) - 100.0).abs() < 1e-9, "{m:?}");
    let lost = r.removed.first().copied().unwrap_or_default();
    assert!(
        (lost.wh - 200.0).abs() < 1e-9 && (lost.cost - 0.03).abs() < 1e-9 && (lost.co2_g - 20.0).abs() < 1e-9,
        "{:?}",
        r.removed
    );
}

// ------------------------------------------------------------------ a hybrid inverter through the API

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn reading(id: &str, part: &str, cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, part, cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

fn meter(values: &[&str]) -> PartCapability {
    PartCapability::new("energy_meter").with_values(values)
}

/// A hybrid inverter, one device with a part per stream, beside a grid
/// meter: its battery's charge and discharge are counted once, at the
/// battery part, the AC output (a reading) is no energy meter, and its
/// capacity is the person's over the device's.
#[tokio::test]
async fn a_hybrid_inverter_is_counted_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let p1 = proto::Device::new(
        "p1",
        vec![Identifier::new("zigbee_ieee", "p1")],
        Availability::Online,
        vec![Part::new("main", vec![meter(&["exported"])])],
    )
    .kind("grid_meter")
    .model("Test");
    let hybrid = proto::Device::new(
        "hybrid",
        vec![Identifier::new("zigbee_ieee", "hybrid")],
        Availability::Online,
        vec![
            Part::new("solar", vec![meter(&["exported"])]).kind("solar_inverter"),
            Part::new(
                "battery",
                vec![
                    PartCapability::new("energy_storage").with_values(&["capacity"]),
                    meter(&["exported"]),
                ],
            )
            .kind("home_battery"),
            Part::new("load", vec![meter(&[])]).kind("home_meter"),
            Part::new(
                "ac",
                vec![PartCapability::new("reading").with_values(&["number"])],
            ),
        ],
    )
    .kind("solar_inverter")
    .model("Test");
    c.module_devices(MODULE, vec![p1, hybrid], true);
    let (grid, hy) = (id_of(c, "p1"), id_of(c, "hybrid"));
    for (d, part, role) in [
        (&grid, "main", "grid"),
        (&hy, "solar", "solar"),
        (&hy, "battery", "battery"),
        (&hy, "load", "home"),
    ] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/devices/{d}"),
            Some(json!({ "parts": { part: { "energy": { "role": role } } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{part}: {}", r.json);
    }
    let t0 = at("2026-06-15T09:30:00Z");
    // Drawn 500, returned 2000, produced 4000, charged 1000, discharged 300:
    // the home used 1800; the load meter counted 1750; the AC output read
    // 3300 and counts nothing.
    for (i, k) in [0.0, 1.0].into_iter().enumerate() {
        let t = t0 + i as i64 * HOUR;
        c.module_readings(
            MODULE,
            vec![
                reading("p1", "main", "energy_meter", "imported", 1000.0 + 500.0 * k, t),
                reading("p1", "main", "energy_meter", "exported", 2000.0 * k, t),
                reading("hybrid", "solar", "energy_meter", "imported", 10.0, t),
                reading("hybrid", "solar", "energy_meter", "exported", 4000.0 * k, t),
                reading("hybrid", "battery", "energy_meter", "imported", 1000.0 * k, t),
                reading("hybrid", "battery", "energy_meter", "exported", 300.0 * k, t),
                reading("hybrid", "battery", "energy_storage", "level", 40.0 + 5.0 * k, t),
                reading("hybrid", "battery", "energy_storage", "capacity", 10_000.0, t),
                reading("hybrid", "load", "energy_meter", "imported", 1750.0 * k, t),
                reading("hybrid", "ac", "reading", "number", 3300.0, t),
            ],
        );
    }
    c.flush(true).await;
    let q = format!(
        "/energy?from={}&to={}",
        format_rfc3339(at("2026-06-15T09:00:00Z")),
        format_rfc3339(at("2026-06-15T11:00:00Z"))
    );
    let get = async |q: &str| {
        let r = call(c, As::Cookie(&sa), None, "GET", q, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        r.json
    };
    let a = get(&q).await;
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 1800.0), "{a}");
    assert!(near(wh(&a["home"]["meter"], "wh"), 1750.0), "{a}");
    let b = &a["battery"];
    assert!(
        near(wh(b, "charged_wh"), 1000.0) && near(wh(b, "discharged_wh"), 300.0),
        "{a}"
    );
    assert_eq!(b["parts"], json!([{ "device": hy, "part": "battery" }]), "{a}");
    assert!(
        near(wh(b, "capacity_wh"), 10_000.0) && near(wh(b, "level_end"), 45.0),
        "{a}"
    );
    assert!(near(wh(&a["solar"], "produced_wh"), 4000.0), "{a}");
    assert_eq!(
        a["parts"],
        json!([]),
        "the hybrid's parts are the balance's, none a consumer: {a}"
    );
    // The flows out of each source add up to what it gave.
    let out_of = |s: &str| -> f64 { ["home", "battery", "grid"].iter().map(|t| flow(&a, s, t)).sum() };
    assert!(
        near(out_of("grid"), 500.0) && near(out_of("sun"), 4000.0) && near(out_of("battery"), 300.0),
        "{a}"
    );
    // A capacity typed by a person wins over the device's.
    {
        let mut m = lock(&c.model);
        let part = m
            .devices
            .get_mut(&hy)
            .and_then(|d| d.parts.get_mut("battery"))
            .and_then(|o| o.energy.as_mut());
        if let Some(e) = part {
            e.capacity_wh = Some(9600.0);
        }
    }
    let a = get(&q).await;
    assert!(near(wh(&a["battery"], "capacity_wh"), 9600.0), "{a}");
}

/// `GET /energy` reads the 5-minute rows of every stream of the balance, a
/// single grid part's too: an hour three hours ago in which the sun returned
/// in the first half and the battery charged in the second gives the flows
/// by step (the battery charged from the grid), not by the hour (from the
/// sun).
#[tokio::test]
async fn the_answer_reads_every_streams_5_minute_rows() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let one = |id: &str, kind: &str, caps: Vec<PartCapability>| {
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .kind(kind)
        .model("Test")
    };
    c.module_devices(
        MODULE,
        vec![
            one("mains", "grid_meter", vec![meter(&["exported"])]),
            one("pv", "solar_inverter", vec![meter(&["exported"])]),
            one(
                "bat",
                "home_battery",
                vec![PartCapability::new("energy_storage"), meter(&["exported"])],
            ),
        ],
        true,
    );
    for (dev, role) in [("mains", "grid"), ("pv", "solar"), ("bat", "battery")] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/devices/{}", id_of(c, dev)),
            Some(json!({ "parts": { "main": { "energy": { "role": role } } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{dev}: {}", r.json);
    }
    let hour = roles::hour_of(homesm_base::time::now_ms()) - 3 * HOUR;
    let (mut drawn, mut returned, mut produced, mut charged) = (1000.0, 0.0, 0.0, 0.0);
    for i in 0..=12 {
        if i > 0 && i <= 6 {
            returned += 300.0;
            produced += 500.0;
        } else if i > 6 {
            drawn += 300.0;
            charged += 100.0;
        }
        let t = hour + i * 5 * MINUTE;
        c.module_readings(
            MODULE,
            vec![
                reading("mains", "main", "energy_meter", "imported", drawn, t),
                reading("mains", "main", "energy_meter", "exported", returned, t),
                reading("pv", "main", "energy_meter", "imported", 0.0, t),
                reading("pv", "main", "energy_meter", "exported", produced, t),
                reading("bat", "main", "energy_meter", "imported", charged, t),
                reading("bat", "main", "energy_meter", "exported", 0.0, t),
            ],
        );
    }
    c.flush(true).await;
    let q = format!(
        "/energy?from={}&to={}",
        format_rfc3339(hour),
        format_rfc3339(hour + HOUR)
    );
    let r = call(c, As::Cookie(&sa), None, "GET", &q, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = r.json;
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 2400.0), "{a}");
    assert!(
        flow(&a, "grid", "battery") > 500.0 && flow(&a, "sun", "battery") < 100.0,
        "by 5-minute step: {a}"
    );
    assert!(near(flow(&a, "sun", "grid"), 1800.0), "{a}");
}

// ------------------------------------------------------------------ after the review

/// What the batteries held at the period's start is of unknown origin: it
/// counts as neither sun nor cost, so the mix's solar share is over all it
/// holds, and the sun the home used through the battery is only the sun's
/// share of what it gave.
#[test]
fn unknown_origin_at_the_periods_start_counts_as_neither_sun_nor_cost() {
    let from = at("2026-06-15T00:00:00Z");
    let (noon, evening) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T19:00:00Z"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(evening, 0.0)]),
                Hours::new(),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(noon, 5000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(noon, 5000.0)]),
                hours(&[(evening, 2000.0)]),
            ),
        ],
    );
    // Half full of unknown origin at the start, full at noon from the sun.
    w.balance.batteries = vec![(
        2,
        levels(Some(10_000.0), Some(50.0), &[(noon, 100.0), (evening, 80.0)]),
    )];
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(near(wh(&a["battery"]["mix"], "solar_share"), 0.5), "{a}");
    assert!(near(wh(&a["battery"]["mix"], "cost_per_kwh"), 0.0), "{a}");
    // Of the evening's 2 kWh, half the sun's.
    assert!(near(wh(&a["solar"], "used_wh"), 1000.0), "{a}");
    assert!(near(wh(&a["ratios"], "self_sufficiency"), 0.5), "{a}");
}

/// With a capacity, the mix is carried across a midnight: the first day's
/// losses leave it at that midnight, while it holds the sun's energy and the
/// night's at 0.10, before the next morning's at 0.40 comes in; taken at the
/// period's end they would cost more. The period's losses are the days'.
#[test]
fn the_mix_across_a_midnight_with_a_capacity() {
    let from = at("2026-06-15T00:00:00Z");
    let (noon, night) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T22:00:00Z"));
    let (morning, evening) = (at("2026-06-16T06:00:00Z"), at("2026-06-16T19:00:00Z"));
    let mut w = work(
        from,
        2,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(night, 2000.0), (morning, 2000.0)]),
                Hours::new(),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(noon, 2000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(noon, 2000.0), (night, 2000.0), (morning, 2000.0)]),
                hours(&[(evening, 3000.0)]),
            ),
        ],
    );
    w.pricing = hourly_prices([(noon, 0.25), (night, 0.10), (morning, 0.40), (evening, 0.40)].into());
    w.balance.batteries = vec![(
        2,
        levels(
            Some(10_000.0),
            Some(0.0),
            &[(noon, 20.0), (night, 36.0), (morning, 56.0), (evening, 26.0)],
        ),
    )];
    let a = answer(&w);
    fits_the_contract(&a);
    let b = &a["battery"];
    // 400 Wh lost the first day, a tenth of 2 kWh of sun and 2 kWh at 0.10;
    // none the second.
    assert!(near(wh(b, "losses_wh"), 400.0), "{a}");
    assert!((wh(b, "losses_cost") - 0.02).abs() < 1e-9, "{a}");
    assert_eq!(b["losses_approximate"], false, "{a}");
    // Then 2 kWh at 0.40 came in, and 3 kWh of 5.6 went out.
    assert!((wh(&b["mix"], "cost_per_kwh") - 0.175).abs() < 1e-9, "{a}");
    assert!((wh(&b["mix"], "solar_share") - 0.321).abs() < 1e-9, "{a}");
    assert!(near(wh(b, "stored_change_wh"), 2600.0), "{a}");
}

/// An hour where one part has no 5-minute rows, in a period whose other
/// hour has them: the first hour by step, the second as a whole.
#[test]
fn an_hour_where_one_part_lacks_5_minute_rows() {
    let from = at("2026-06-15T00:00:00Z");
    let (h1, h2) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T13:00:00Z"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h1, 1800.0), (h2, 1800.0)]),
                hours(&[(h1, 1800.0), (h2, 1800.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h1, 3000.0), (h2, 3000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(h1, 600.0), (h2, 600.0)]),
                Hours::new(),
            ),
        ],
    );
    let halves = |h: i64, first: (f64, f64), second: (f64, f64)| -> Vec<(i64, (f64, f64))> {
        (0..12)
            .map(|i| (h + i * 5 * MINUTE, if i < 6 { first } else { second }))
            .collect()
    };
    let both = |a: Vec<(i64, (f64, f64))>, b: Vec<(i64, (f64, f64))>| -> BTreeMap<i64, (f64, f64)> {
        a.into_iter().chain(b).collect()
    };
    stepped(
        &mut w,
        vec![
            both(
                halves(h1, (0.0, 300.0), (300.0, 0.0)),
                halves(h2, (0.0, 300.0), (300.0, 0.0)),
            ),
            both(
                halves(h1, (0.0, 500.0), (0.0, 0.0)),
                halves(h2, (0.0, 500.0), (0.0, 0.0)),
            ),
            // The battery's rows of the second hour are missing.
            halves(h1, (0.0, 0.0), (100.0, 0.0)).into_iter().collect(),
        ],
    );
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(
        near(flow(&a, "grid", "battery"), 600.0) && near(flow(&a, "sun", "battery"), 600.0),
        "the first hour by step, the second whole: {a}"
    );
    assert!(near(wh(&a["home"], "wh"), 4800.0), "{a}");
}

/// A day the clocks go forward has 23 hours; its losses are a day's.
#[test]
fn a_23_hour_day() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let (from, to) = (at("2026-03-28T23:00:00Z"), at("2026-03-29T22:00:00Z"));
    let (night, evening) = (at("2026-03-29T01:00:00Z"), at("2026-03-29T18:00:00Z"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(night, 3000.0)]),
                Hours::new(),
            ),
            (
                part("d_battery", Role::Battery, 3),
                hours(&[(night, 3000.0)]),
                hours(&[(evening, 2500.0)]),
            ),
        ],
    );
    (w.to, w.now) = (to, to);
    w.days = days_of(&tz, from, to, to).unwrap();
    w.balance.batteries = vec![(
        1,
        levels(Some(10_000.0), Some(10.0), &[(night, 40.0), (evening, 14.0)]),
    )];
    let a = answer(&w);
    fits_the_contract(&a);
    assert_eq!(a["hours"].as_array().map(Vec::len), Some(23), "{a}");
    assert!(near(wh(&a["battery"], "losses_wh"), 100.0), "{a}");
}

/// What no source covered is said: returned beyond what the sun gave, with
/// no battery. The flows into the home add up to its use, and above timing
/// everything else says the meters disagree, though it is above zero.
#[test]
fn unplaced_energy_is_said() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let a = answer(&work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h, 1000.0)]),
                hours(&[(h, 500.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 200.0)]),
            ),
        ],
    ));
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 700.0), "{a}");
    assert!(near(wh(&a["home"], "unplaced_wh"), 300.0), "{a}");
    let into: f64 = ["grid", "sun", "battery", "car"]
        .iter()
        .map(|s| flow(&a, s, "home"))
        .sum();
    assert!(near(into, 700.0), "{a}");
    assert!(wh(&a["rest"], "wh") > 0.0, "{a}");
    assert_eq!(a["rest"]["reason"], "meters_disagree", "{a}");
}

/// A charger the person may not see is in the balance, never listed.
#[test]
fn a_charger_the_person_may_not_see() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T19:00:00Z");
    let mut car = part("d_car", Role::Charger, 3);
    car.visible = false;
    let a = answer(&work(
        from,
        1,
        vec![
            (part("d_grid", Role::Grid, 1), hours(&[(h, 3000.0)]), Hours::new()),
            (car, hours(&[(h, 2000.0)]), hours(&[(h, 500.0)])),
        ],
    ));
    fits_the_contract(&a);
    assert!(a.get("chargers").is_none(), "{a}");
    assert!(
        near(flow(&a, "car", "home"), 500.0) && near(wh(&a["home"], "wh"), 3500.0),
        "{a}"
    );
}

/// A meter that reports every 15 minutes puts each quarter's energy in one
/// step: by step the sun would return energy in steps it gave none, so the
/// hour is split as a whole.
#[test]
fn a_meter_every_15_minutes_is_split_by_the_hour() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut w = work(
        from,
        1,
        vec![
            (part("d_grid", Role::Grid, 1), Hours::new(), hours(&[(h, 1800.0)])),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
        ],
    );
    stepped(
        &mut w,
        vec![
            (0..12).map(|i| (h + i * 5 * MINUTE, (0.0, 150.0))).collect(),
            // The inverter's rows: one a quarter hour, the reading's.
            (0..12)
                .filter(|i| i % 3 == 2)
                .map(|i| (h + i * 5 * MINUTE, (0.0, 750.0)))
                .collect(),
        ],
    );
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(
        near(flow(&a, "sun", "grid"), 1800.0) && near(flow(&a, "sun", "home"), 1200.0),
        "{a}"
    );
    assert!(a["home"].get("unplaced_wh").is_none(), "{a}");
}

/// A step whose energy has no reading of its own (a gap's share) makes its
/// hour split as a whole.
#[test]
fn steps_without_a_reading_split_their_hour_whole() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let halves = |first: (f64, f64), second: (f64, f64)| -> BTreeMap<i64, (f64, f64)> {
        (0..12)
            .map(|i| (h + i * 5 * MINUTE, if i < 6 { first } else { second }))
            .collect()
    };
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h, 1800.0)]),
                hours(&[(h, 1800.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
            (
                part("d_battery", Role::Battery, 5),
                hours(&[(h, 600.0)]),
                Hours::new(),
            ),
        ],
    );
    stepped(
        &mut w,
        vec![
            halves((0.0, 300.0), (300.0, 0.0)),
            halves((0.0, 500.0), (0.0, 0.0)),
            halves((0.0, 0.0), (100.0, 0.0)),
        ],
    );
    // The battery's seventh step has its share of energy and no reading.
    w.balance.steps[2].1 = part_steps(&w.steps[2], |t| t != h + 6 * 5 * MINUTE);
    let a = answer(&w);
    assert!(
        near(flow(&a, "sun", "battery"), 600.0) && near(flow(&a, "grid", "battery"), 0.0),
        "{a}"
    );
}

/// Each role counts its top-level parts: a panel string below its inverter
/// and a battery module below its battery are inside them.
#[test]
fn each_roles_top_level_parts_only() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut string = part("d_string", Role::Solar, 5);
    string.parent = Some(roles::PartRef::new("d_inverter", "main"));
    let mut module = part("d_module", Role::Battery, 9);
    module.parent = Some(roles::PartRef::new("d_battery", "main"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(h, 0.0)]),
                hours(&[(h, 1000.0)]),
            ),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
            (string, Hours::new(), hours(&[(h, 2900.0)])),
            (
                part("d_battery", Role::Battery, 7),
                hours(&[(h, 1000.0)]),
                Hours::new(),
            ),
            (module, hours(&[(h, 990.0)]), Hours::new()),
        ],
    );
    w.balance.batteries = vec![
        (3, levels(Some(10_000.0), Some(20.0), &[(h, 30.0)])),
        (4, levels(Some(5_000.0), Some(20.0), &[(h, 40.0)])),
    ];
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(near(wh(&a["solar"], "produced_wh"), 3000.0), "{a}");
    assert_eq!(
        a["solar"]["parts"],
        json!([{ "device": "d_inverter", "part": "main" }]),
        "{a}"
    );
    let b = &a["battery"];
    assert!(
        near(wh(b, "charged_wh"), 1000.0)
            && near(wh(b, "capacity_wh"), 10_000.0)
            && near(wh(b, "level_end"), 30.0),
        "{a}"
    );
    assert!(near(wh(&a["home"], "wh"), 1000.0), "{a}");
}

/// Without a capacity the mix empties at the bottom of each cycle: back at
/// the week's lowest level, what it still holds leaves as the cycle's loss
/// with its cost, so it holds no more than one cycle; a state `empty` does
/// the same.
#[test]
fn without_a_capacity_the_mix_empties_at_each_cycles_bottom() {
    let from = at("2026-06-15T00:00:00Z");
    let (night, evening) = (at("2026-06-15T02:00:00Z"), at("2026-06-15T19:00:00Z"));
    let low = levels(
        None,
        None,
        &[(from - 2 * DAY, 20.0), (night, 50.0), (evening, 20.0)],
    );
    let moved = |a: i64, z: i64| -> f64 {
        [(night, 3000.0), (evening, -2700.0)]
            .iter()
            .filter(|(t, _)| *t >= a && *t < z)
            .map(|(_, x)| x)
            .sum()
    };
    let lost = losses(&[&low], &moved, from, from + DAY, &[]);
    assert!(
        lost.each.contains(&Loss {
            at: evening + HOUR,
            lost: Lost::All
        }),
        "{:?}",
        lost.each
    );
    let hour = |start: i64, s: Step, price: f64| HourIn {
        shared: 0.0,
        shared_price: 0.0,
        start,
        steps: vec![s],
        price: Some(price),
        intensity: None,
    };
    let input = [
        hour(
            night,
            Step {
                drawn: 3000.0,
                charged: 3000.0,
                ..Step::default()
            },
            0.10,
        ),
        hour(
            evening,
            Step {
                discharged: 2700.0,
                ..Step::default()
            },
            0.40,
        ),
    ];
    let r = run(&input, Mix::default(), &lost.each);
    assert_eq!(r.mix_end, Mix::default(), "{r:?}");
    let cycle: f64 = r.removed.iter().map(|x| x.cost).sum();
    assert!((cycle - 0.03).abs() < 1e-9, "{:?}", r.removed);
    // Through the answer: the mix holds nothing at the end.
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(night, 3000.0), (evening, 300.0)]),
                Hours::new(),
            ),
            (
                part("d_battery", Role::Battery, 3),
                hours(&[(night, 3000.0)]),
                hours(&[(evening, 2700.0)]),
            ),
        ],
    );
    w.balance.batteries = vec![(1, low.clone())];
    let a = answer(&w);
    assert!(a["battery"].get("mix").is_none(), "{a}");
    // A state `empty` is a bottom too.
    let empty = Levels {
        states: vec![(evening + 30 * MINUTE, true)],
        ..levels(None, Some(50.0), &[(night, 60.0)])
    };
    let lost = losses(&[&empty], &moved, from, from + DAY, &[]);
    assert!(
        lost.each.contains(&Loss {
            at: evening + 30 * MINUTE,
            lost: Lost::All
        }),
        "{:?}",
        lost.each
    );
}

/// A battery replaced counts within its span: the old part's levels and
/// capacity up to the swap's hour, the new one's from it.
#[test]
fn a_replaced_battery_counts_within_its_span() {
    let from = at("2026-06-15T00:00:00Z");
    let (swap, evening) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T19:00:00Z"));
    let old = Levels {
        until: Some(swap),
        ..levels(
            Some(10_000.0),
            Some(50.0),
            &[(from + HOUR, 50.0), (evening, 99.0)],
        )
    }
    .within();
    let new = Levels {
        from: Some(swap),
        ..levels(Some(5_000.0), Some(70.0), &[(swap, 20.0), (evening, 40.0)])
    }
    .within();
    assert_eq!(
        old.hours.readings().collect::<Vec<_>>(),
        vec![(from + HOUR, 50.0)],
        "the old part's level after the swap is not its"
    );
    assert_eq!(new.before, Some(70.0), "what the new part held at the swap");
    let b = [&old, &new];
    assert_eq!(level(&b, from), Some(50.0));
    assert_eq!(level(&b, evening + HOUR), Some(40.0));
    assert_eq!(capacity(&b, evening + HOUR), Some(5_000.0));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(evening, 1000.0)]),
                Hours::new(),
            ),
            (part("d_old", Role::Battery, 3), Hours::new(), Hours::new()),
            (
                part("d_new", Role::Battery, 5),
                hours(&[(evening, 1000.0)]),
                Hours::new(),
            ),
        ],
    );
    w.balance.batteries = vec![(1, old), (2, new)];
    let a = answer(&w);
    let b = &a["battery"];
    assert!(
        near(wh(b, "capacity_wh"), 5_000.0) && near(wh(b, "level_end"), 40.0),
        "{a}"
    );
    assert!(near(wh(b, "level_start"), 50.0), "{a}");
}

/// A gain the meters show (losses below zero) enters the mix as unknown
/// origin and never raises its cost or CO₂.
#[test]
fn a_gain_enters_the_mix_as_unknown_origin() {
    let mut m = Mix {
        grid_wh: 1000.0,
        cost: 0.3,
        co2_g: 200.0,
        ..Mix::default()
    };
    let t = m.lose(-100.0);
    assert_eq!(
        (m.grid_wh, m.unknown_wh, m.cost, m.co2_g),
        (1000.0, 100.0, 0.3, 200.0)
    );
    assert_eq!((t.cost, t.co2_g), (0.0, 0.0));
}

/// With a capacity, a day whose start has no level is left out: the
/// period's losses are the other days', marked approximate.
#[test]
fn losses_leave_out_a_day_without_a_level() {
    let from = at("2026-06-15T00:00:00Z");
    let (day1, day2) = (at("2026-06-15T12:00:00Z"), at("2026-06-16T12:00:00Z"));
    let mut w = work(
        from,
        2,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(day1, 2000.0), (day2, 2000.0)]),
                Hours::new(),
            ),
            (
                part("d_battery", Role::Battery, 3),
                hours(&[(day1, 2000.0), (day2, 2000.0)]),
                Hours::new(),
            ),
        ],
    );
    // No level before the period: the first day has none at its start.
    w.balance.batteries = vec![(1, levels(Some(10_000.0), None, &[(day1, 20.0), (day2, 39.0)]))];
    let a = answer(&w);
    fits_the_contract(&a);
    let b = &a["battery"];
    assert!(near(wh(b, "losses_wh"), 100.0), "the second day's: {a}");
    assert_eq!(b["losses_approximate"], true, "{a}");
}

/// A car's return to the home is priced at the hour's import price and
/// carries the hour's intensity: its origin is not known.
#[test]
fn a_cars_return_is_priced_at_the_hours_price() {
    let mut b = Balance::new(Mix::default(), Vec::new());
    let o = b.hour(&HourIn {
        shared: 0.0,
        shared_price: 0.0,
        start: at("2026-06-15T19:00:00Z"),
        steps: vec![Step {
            from_car: 1000.0,
            ..Step::default()
        }],
        price: Some(0.3),
        intensity: Some(200.0),
    });
    assert!(
        (o.cost_in - 0.3).abs() < 1e-9 && (o.co2_in - 200.0).abs() < 1e-9,
        "{o:?}"
    );
}

/// The grid's drawn and returned in each step are netted as the hour's are
/// (`roles::grid_hour`, over the parts with energy in the hour): in the
/// first half one phase draws 150 Wh and returns 50 Wh a step alone, which
/// the hour nets to 100 Wh drawn, so the step is 100 drawn and none
/// returned, never 150 and 50.
#[test]
fn each_steps_grid_is_netted_as_the_hours() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let halves = |first: (f64, f64), second: (f64, f64)| -> BTreeMap<i64, (f64, f64)> {
        (0..12)
            .map(|i| (h + i * 5 * MINUTE, if i < 6 { first } else { second }))
            .collect()
    };
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_l1", Role::Grid, 1),
                hours(&[(h, 1500.0)]),
                hours(&[(h, 300.0)]),
            ),
            (part("d_l2", Role::Grid, 3), Hours::new(), hours(&[(h, 900.0)])),
            (
                part("d_inverter", Role::Solar, 5),
                Hours::new(),
                hours(&[(h, 600.0)]),
            ),
        ],
    );
    stepped(
        &mut w,
        vec![
            halves((150.0, 50.0), (100.0, 0.0)),
            halves((0.0, 0.0), (0.0, 150.0)),
            halves((0.0, 0.0), (0.0, 100.0)),
        ],
    );
    let rp = RoleParts::of(&w.parts);
    let st = Structure::of(&w.parts);
    let nesting = st.nesting();
    let p = Parts {
        rp: &rp,
        nesting: &nesting,
    };
    let ins: Vec<BTreeMap<i64, f64>> = vec![[(h, 1500.0)].into(), BTreeMap::new(), BTreeMap::new()];
    let outs: Vec<BTreeMap<i64, f64>> = vec![[(h, 300.0)].into(), [(h, 900.0)].into(), [(h, 600.0)].into()];
    let hin = hour_in(&w, &ins, &outs, &p, h);
    assert_eq!(hin.steps.len(), 12, "{hin:?}");
    let (first, last) = (hin.steps[0], hin.steps[11]);
    assert!(
        (first.drawn - 100.0).abs() < 1e-9 && first.returned.abs() < 1e-9,
        "{first:?}"
    );
    assert!(
        last.drawn.abs() < 1e-9 && (last.returned - 50.0).abs() < 1e-9,
        "{last:?}"
    );
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(near(wh(&a["grid"], "drawn_wh"), 600.0), "{a}");
}

/// `energy: null` clears a capacity a person typed, as it clears what else
/// they set, and keeps what answers wrote.
#[test]
fn clearing_a_parts_energy_clears_its_capacity() {
    let pe = roles::PartEnergy {
        role: Some(Role::Battery),
        capacity_wh: Some(9600.0),
        declined: vec![Role::Grid],
        ..roles::PartEnergy::default()
    };
    let c = pe.cleared();
    assert_eq!((c.capacity_wh, c.declined), (None, vec![Role::Grid]));
}

/// A meter that reports every quarter hour puts each quarter's energy in one
/// step and has no reading in the two between: its hour is split as a
/// whole, also when every meter reports at the same steps and the steps
/// would place everything.
#[test]
fn a_meter_every_15_minutes_is_always_split_by_the_hour() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut w = work(
        from,
        1,
        vec![
            (part("d_grid", Role::Grid, 1), Hours::new(), hours(&[(h, 1800.0)])),
            (
                part("d_inverter", Role::Solar, 3),
                Hours::new(),
                hours(&[(h, 3000.0)]),
            ),
        ],
    );
    let quarters = |x: f64| -> BTreeMap<i64, (f64, f64)> {
        (0..12)
            .filter(|i| i % 3 == 2)
            .map(|i| (h + i * 5 * MINUTE, (0.0, x)))
            .collect()
    };
    stepped(&mut w, vec![quarters(450.0), quarters(750.0)]);
    let rp = RoleParts::of(&w.parts);
    let st = Structure::of(&w.parts);
    let nesting = st.nesting();
    let p = Parts {
        rp: &rp,
        nesting: &nesting,
    };
    let ins: Vec<BTreeMap<i64, f64>> = vec![BTreeMap::new(), BTreeMap::new()];
    let outs: Vec<BTreeMap<i64, f64>> = vec![[(h, 1800.0)].into(), [(h, 3000.0)].into()];
    assert_eq!(hour_in(&w, &ins, &outs, &p, h).steps.len(), 1);
}

/// Steps that would bring the home more than the hour's use and the timing
/// threshold split the hour whole: returned in the first half with no
/// source, drawn in the second, the hour used nothing.
#[test]
fn steps_that_bring_the_home_more_than_its_hour_split_it_whole() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut w = work(
        from,
        1,
        vec![(
            part("d_grid", Role::Grid, 1),
            hours(&[(h, 600.0)]),
            hours(&[(h, 600.0)]),
        )],
    );
    stepped(
        &mut w,
        vec![
            (0..12)
                .map(|i| {
                    (
                        h + i * 5 * MINUTE,
                        if i < 6 { (0.0, 100.0) } else { (100.0, 0.0) },
                    )
                })
                .collect(),
        ],
    );
    let a = answer(&w);
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 0.0), "{a}");
    assert!(near(flow(&a, "grid", "home"), 0.0), "the hour as a whole: {a}");
    assert!(near(wh(&a["home"], "unplaced_wh"), 600.0), "{a}");
}

/// A cycle's bottom empties the mix once: when the level comes down from
/// above to within a point of the week's lowest, never again while it stays
/// there or as it starts to climb, and again once it has been above and
/// comes down.
#[test]
fn a_cycles_bottom_empties_the_mix_once() {
    let from = at("2026-06-15T00:00:00Z");
    let t = |h: i64| from + h * HOUR;
    // The week's low, 20 %, two days before.
    let l = levels(
        None,
        None,
        &[
            (t(-48), 20.0),
            (t(1), 80.0),
            (t(2), 50.0),
            (t(3), 20.0),
            (t(4), 20.0),
            (t(5), 20.5),
            (t(6), 21.0),
            (t(7), 60.0),
            (t(8), 20.0),
        ],
    );
    let lost = losses(&[&l], &|_, _| 0.0, from, from + DAY, &[]);
    let bottoms: Vec<i64> = lost
        .each
        .iter()
        .filter(|x| x.lost == Lost::All)
        .map(|x| x.at)
        .collect();
    assert_eq!(bottoms, vec![t(4), t(9)], "{:?}", lost.each);
}

/// Levels and states beyond the most kept keep the newest.
#[test]
fn the_newest_rows_are_kept() {
    let mut v: Vec<usize> = (0..MAX_ROWS + 5).collect();
    newest(&mut v);
    assert_eq!((v.len(), v.first().copied()), (MAX_ROWS, Some(5)));
}

/// The device that gave the carbon intensity is named only to someone who
/// may see it; the grams are the home's for anyone who may see the grid.
#[test]
fn the_carbon_source_only_for_who_may_see_it() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let mut w = work(
        from,
        1,
        vec![(part("d_grid", Role::Grid, 1), hours(&[(h, 1000.0)]), Hours::new())],
    );
    w.balance.carbon = Some(("d_carbon".into(), false));
    w.balance.intensity = Series::of(&[(h, 300.0)]);
    let a = answer(&w);
    assert!(near(wh(&a["co2"], "g"), 300.0), "{a}");
    assert!(a["co2"].get("source").is_none(), "{a}");
}

/// Energy returned with no solar and no battery part: a source is missing,
/// and everything else says so, above zero too.
#[test]
fn returned_with_no_solar_or_battery_part_keeps_missing_source() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T12:00:00Z");
    let a = answer(&work(
        from,
        1,
        vec![(
            part("d_grid", Role::Grid, 1),
            hours(&[(h, 1000.0)]),
            hours(&[(h, 300.0)]),
        )],
    ));
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "unplaced_wh"), 300.0), "{a}");
    assert!(wh(&a["rest"], "wh") > 0.0, "{a}");
    assert_eq!(a["rest"]["reason"], "missing_source", "{a}");
}

/// A battery swapped in the day: what the old battery held at the swap and
/// what the new one held then are no losses, each side of the swap its own.
#[test]
fn a_battery_swap_is_no_loss() {
    let from = at("2026-06-15T00:00:00Z");
    let swap = at("2026-06-15T12:00:00Z");
    let old = Levels {
        until: Some(swap),
        ..levels(Some(10_000.0), Some(50.0), &[(from + HOUR, 50.0)])
    }
    .within();
    let new = Levels {
        from: Some(swap),
        ..levels(
            Some(10_000.0),
            None,
            &[(swap - HOUR, 80.0), (swap + 5 * HOUR, 80.0)],
        )
    }
    .within();
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(swap, 1000.0)]),
                Hours::new(),
            ),
            (part("d_old", Role::Battery, 3), Hours::new(), Hours::new()),
            (part("d_new", Role::Battery, 5), Hours::new(), Hours::new()),
        ],
    );
    w.balance.batteries = vec![(1, old), (2, new)];
    let a = answer(&w);
    fits_the_contract(&a);
    let b = &a["battery"];
    assert!(near(wh(b, "losses_wh"), 0.0), "{a}");
    assert_eq!(b["losses_approximate"], false, "{a}");
    assert!(near(wh(b, "stored_change_wh"), 0.0), "{a}");
}

/// A battery's levels and the losses go into a day's document and back.
#[test]
fn levels_and_losses_go_to_a_document_and_back() {
    let l = Levels {
        states: vec![(7, true)],
        from: Some(3),
        ..levels(Some(9600.0), Some(40.0), &[(0, 41.5)])
    };
    let back: Levels = serde_json::from_value(serde_json::to_value(&l).unwrap()).unwrap();
    assert_eq!(back, l);
    let x = Losses {
        each: vec![Loss {
            at: 9,
            lost: Lost::All,
        }],
        wh: Some(12.5),
        stored_change: None,
        approximate: true,
        span: (0, 9),
        spans_wh: Some(12.5),
    };
    let back: Losses = serde_json::from_value(serde_json::to_value(&x).unwrap()).unwrap();
    assert_eq!(back, x);
    // A day's balance as its document keeps it: what it moved is not kept.
    let d = DayBalance {
        start: 5,
        mix_end: Mix {
            sun_wh: 1200.0,
            grid_wh: 300.0,
            cost: 0.09,
            ..Mix::default()
        },
        spans_wh: Some(150.0),
        parts: vec![PartPaid {
            device: "d_car".into(),
            part: "main".into(),
            wh: 7000.0,
            ..PartPaid::default()
        }],
        ..DayBalance::default()
    };
    let back: DayBalance = serde_json::from_value(serde_json::to_value(&d).unwrap()).unwrap();
    assert_eq!(back, d);
}

/// A step with no reading of its own sends its hour whole, read through the
/// answer: every meter missed its report at a quarter past, so the step
/// after holds two steps' energy and the step at a quarter past has no row.
#[tokio::test]
async fn a_step_with_no_reading_sends_its_hour_whole() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let one = |id: &str, kind: &str, caps: Vec<PartCapability>| {
        proto::Device::new(
            id,
            vec![Identifier::new("zigbee_ieee", id)],
            Availability::Online,
            vec![Part::new("main", caps)],
        )
        .kind(kind)
        .model("Test")
    };
    c.module_devices(
        MODULE,
        vec![
            one("mains", "grid_meter", vec![meter(&["exported"])]),
            one("pv", "solar_inverter", vec![meter(&["exported"])]),
            one(
                "bat",
                "home_battery",
                vec![PartCapability::new("energy_storage"), meter(&["exported"])],
            ),
        ],
        true,
    );
    for (dev, role) in [("mains", "grid"), ("pv", "solar"), ("bat", "battery")] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "PATCH",
            &format!("/devices/{}", id_of(c, dev)),
            Some(json!({ "parts": { "main": { "energy": { "role": role } } } })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{dev}: {}", r.json);
    }
    let hour = roles::hour_of(homesm_base::time::now_ms()) - 3 * HOUR;
    let (mut drawn, mut returned, mut produced, mut charged) = (1000.0, 0.0, 0.0, 0.0);
    for i in 0..=12 {
        if i > 0 && i <= 6 {
            returned += 300.0;
            produced += 500.0;
        } else if i > 6 {
            drawn += 300.0;
            charged += 100.0;
        }
        if i == 3 {
            continue;
        }
        let t = hour + i * 5 * MINUTE;
        c.module_readings(
            MODULE,
            vec![
                reading("mains", "main", "energy_meter", "imported", drawn, t),
                reading("mains", "main", "energy_meter", "exported", returned, t),
                reading("pv", "main", "energy_meter", "imported", 0.0, t),
                reading("pv", "main", "energy_meter", "exported", produced, t),
                reading("bat", "main", "energy_meter", "imported", charged, t),
                reading("bat", "main", "energy_meter", "exported", 0.0, t),
            ],
        );
    }
    c.flush(true).await;
    let q = format!(
        "/energy?from={}&to={}",
        format_rfc3339(hour),
        format_rfc3339(hour + HOUR)
    );
    let r = call(c, As::Cookie(&sa), None, "GET", &q, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let a = r.json;
    fits_the_contract(&a);
    assert!(near(wh(&a["home"], "wh"), 2400.0), "{a}");
    assert!(
        near(flow(&a, "sun", "battery"), 600.0) && near(flow(&a, "grid", "battery"), 0.0),
        "the hour as a whole: {a}"
    );
}

// ------------------------------------------------------------------ what a part's energy cost

/// The listed part `device` of the answer.
fn listed<'a>(a: &'a Json, device: &str) -> &'a Json {
    a["parts"]
        .as_array()
        .and_then(|l| l.iter().find(|p| p["device"] == device))
        .unwrap_or(&Json::Null)
}

/// The battery keeps the sun's share overnight: charged from the sun at
/// noon, discharged at 21:00 into a lamp, which gets that energy from the
/// sun, at no cost; at the grid's price it would have cost 0.25.
#[test]
fn battery_energy_keeps_its_solar_share_overnight() {
    let from = at("2026-06-15T00:00:00Z");
    let (noon, evening) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T21:00:00Z"));
    let w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                Hours::new(),
                hours(&[(noon, 1000.0)]),
            ),
            (
                part("d_pv", Role::Solar, 3),
                Hours::new(),
                hours(&[(noon, 3000.0)]),
            ),
            (
                part("d_bat", Role::Battery, 5),
                hours(&[(noon, 2000.0)]),
                hours(&[(evening, 1000.0)]),
            ),
            (
                part("d_lamp", Role::Consumer, 7),
                hours(&[(evening, 1000.0)]),
                Hours::new(),
            ),
        ],
    );
    let a = answer(&w);
    fits_the_contract(&a);
    let lamp = listed(&a, "d_lamp");
    assert!(near(wh(lamp, "sun_share"), 1.0), "{a}");
    assert!(wh(lamp, "cost").abs() < 1e-9, "{a}");
    assert!((wh(lamp, "cost_at_grid_price") - 0.25).abs() < 1e-9, "{a}");
}

/// Over a day with the battery charged from the grid at night (5 kWh at
/// 0.25) and discharged in the evening (4.5 kWh: a fridge 3 kWh, the rest
/// 1.5 kWh), the losses 0.5 kWh: the fridge, the rest and the losses add up
/// to the cost of the energy drawn.
#[test]
fn devices_rest_and_losses_add_up_to_the_cost_drawn() {
    let from = at("2026-06-15T00:00:00Z");
    let (night, evening) = (at("2026-06-15T02:00:00Z"), at("2026-06-15T20:00:00Z"));
    let mut w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(night, 5000.0)]),
                Hours::new(),
            ),
            (
                part("d_bat", Role::Battery, 3),
                hours(&[(night, 5000.0)]),
                hours(&[(evening, 4500.0)]),
            ),
            (
                part("d_fridge", Role::Consumer, 5),
                hours(&[(evening, 3000.0)]),
                Hours::new(),
            ),
        ],
    );
    w.balance.batteries = vec![(
        1,
        levels(Some(10_000.0), Some(0.0), &[(night, 50.0), (evening, 0.0)]),
    )];
    let a = answer(&w);
    fits_the_contract(&a);
    let (fridge, rest) = (wh(listed(&a, "d_fridge"), "cost"), wh(&a["rest"], "cost"));
    let losses = wh(&a["battery"], "losses_cost");
    assert!(near(wh(&a["battery"], "losses_wh"), 500.0), "{a}");
    assert!((fridge - 0.75).abs() < 1e-4 && (rest - 0.375).abs() < 1e-4, "{a}");
    assert!(
        (fridge + rest + losses - wh(&a["grid"], "cost")).abs() < 1e-3,
        "{fridge} + {rest} + {losses}: {a}"
    );
}

/// On a sunny day a heater's energy at noon is the sun's: it costs nothing,
/// while at the grid's price it would have cost 0.5; in the evening it
/// draws from the grid at 0.25 either way.
#[test]
fn cost_at_grid_price_against_cost_on_a_sunny_day() {
    let from = at("2026-06-15T00:00:00Z");
    let (noon, evening) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T20:00:00Z"));
    let w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(evening, 1000.0)]),
                hours(&[(noon, 1000.0)]),
            ),
            (
                part("d_pv", Role::Solar, 3),
                Hours::new(),
                hours(&[(noon, 3000.0)]),
            ),
            (
                part("d_heater", Role::Consumer, 5),
                hours(&[(noon, 2000.0), (evening, 1000.0)]),
                Hours::new(),
            ),
        ],
    );
    let a = answer(&w);
    fits_the_contract(&a);
    let heater = listed(&a, "d_heater");
    assert!((wh(heater, "cost") - 0.25).abs() < 1e-9, "{a}");
    assert!((wh(heater, "cost_at_grid_price") - 0.75).abs() < 1e-9, "{a}");
    assert!((wh(heater, "sun_share") - 0.667).abs() < 1e-9, "{a}");
}

/// Without a solar or a battery part a part's cost is the grid's, as
/// before, and it has no sun share.
#[test]
fn without_solar_or_battery_a_parts_cost_is_unchanged() {
    let from = at("2026-06-15T00:00:00Z");
    let h = at("2026-06-15T20:00:00Z");
    let w = work(
        from,
        1,
        vec![
            (part("d_grid", Role::Grid, 1), hours(&[(h, 1000.0)]), Hours::new()),
            (
                part("d_heater", Role::Consumer, 3),
                hours(&[(h, 800.0)]),
                Hours::new(),
            ),
        ],
    );
    let a = answer(&w);
    let heater = listed(&a, "d_heater");
    assert!((wh(heater, "cost") - 0.2).abs() < 1e-9, "{a}");
    assert!(
        heater.get("sun_share").is_none() && heater.get("cost_at_grid_price").is_none(),
        "{a}"
    );
}

/// A battery's history offers a capacity after its first week with two full
/// cycles, the median of the energy moved per percent × 100; none with one
/// cycle, nor with two more than a week apart.
#[test]
fn a_capacity_is_offered_after_the_first_week_of_full_cycles() {
    // A full cycle from hour `h0`: 5 %, nine hours charging `per` × 10 Wh
    // a hour up to 95 %, nine discharging back to 5 %.
    let cycle = |h0: i64, per: f64| -> Vec<LevelHour> {
        let mut out = vec![LevelHour {
            start: h0 * HOUR,
            level: Some(5.0),
            ..LevelHour::default()
        }];
        for i in 1..=9 {
            out.push(LevelHour {
                start: (h0 + i) * HOUR,
                level: Some(5.0 + 10.0 * i as f64),
                charged: per * 10.0,
                ..LevelHour::default()
            });
        }
        for i in 1..=9 {
            out.push(LevelHour {
                start: (h0 + 9 + i) * HOUR,
                level: Some(95.0 - 10.0 * i as f64),
                discharged: per * 10.0,
                ..LevelHour::default()
            });
        }
        out
    };
    let one = cycle(0, 100.0);
    assert_eq!(offered(&one), None, "one cycle");
    let two_apart = [cycle(0, 100.0), cycle(8 * 24, 100.0)].concat();
    assert_eq!(offered(&two_apart), None, "two cycles more than a week apart");
    let two = [cycle(0, 100.0), cycle(48, 90.0), cycle(96, 96.0)].concat();
    let x = offered(&two).unwrap();
    assert!((x - 9600.0).abs() < 1e-6, "{x}");
}

/// (Review A.4) A discharge no flow placed (the meters out of step: a
/// charge no source covered beside it) leaves the mix with its cost and
/// CO₂ as a loss, so parts, rest and losses still add up.
#[test]
fn an_unplaced_discharge_keeps_its_money_as_a_loss() {
    let start = at("2026-06-15T10:00:00Z");
    let mix = Mix {
        grid_wh: 1000.0,
        cost: 0.3,
        co2_g: 400.0,
        ..Mix::default()
    };
    let hour = HourIn {
        start,
        steps: vec![Step {
            charged: 500.0,
            discharged: 1000.0,
            ..Step::default()
        }],
        price: Some(0.3),
        intensity: Some(400.0),
        ..HourIn::default()
    };
    let r = run(&[hour], mix, &[]);
    let lost: (f64, f64, f64) = r
        .removed
        .iter()
        .fold((0.0, 0.0, 0.0), |a, x| (a.0 + x.wh, a.1 + x.cost, a.2 + x.co2_g));
    assert!(
        near(lost.0, 500.0) && near(lost.1, 0.15) && near(lost.2, 200.0),
        "{:?}",
        r.removed
    );
    let placed = r.hours[0].cost_in;
    assert!(near(placed + lost.1, 0.3), "{placed} + {lost:?}");
}

/// (Review A.3) Without a capacity, losses run between day ends at the same
/// level: a charge on the first day before its midnight is outside them,
/// though the level was the same at midday a week apart.
#[test]
fn losses_without_a_capacity_run_between_midnights() {
    let from = at("2026-06-01T00:00:00Z");
    let t = |d: i64, h: i64| from + d * DAY + h * HOUR;
    let parts = vec![
        (
            part("d_grid", Role::Grid, 1),
            hours(&[(t(0, 15), 1000.0)]),
            Hours::new(),
        ),
        (
            part("d_battery", Role::Battery, 3),
            hours(&[(t(0, 15), 1000.0)]),
            Hours::new(),
        ),
    ];
    let levels = levels(
        None,
        Some(40.0),
        &[
            (t(0, 11), 50.0),
            (t(0, 23), 55.0),
            (t(8, 11), 50.0),
            (t(8, 23), 55.0),
        ],
    );
    let mut w = work(from, 10, parts);
    w.balance.batteries = vec![(1, levels)];
    let a = answer(&w);
    assert!(near(wh(&a["battery"], "losses_wh"), 0.0), "{a}");
}

/// (Review A.1) With `group=month` each month carries what its days carry:
/// the credit, the sun's, the batteries' and the home's figures, and every
/// standing charge, the export tariff's with the import's; the months add
/// up to the period's net total.
#[test]
fn months_carry_what_days_carry() {
    let from = at("2026-06-01T00:00:00Z");
    let t = |d: i64, h: i64| from + d * DAY + h * HOUR;
    let parts = vec![
        (
            part("d_grid", Role::Grid, 1),
            hours(&[(t(1, 20), 2000.0)]),
            hours(&[(t(1, 12), 1500.0)]),
        ),
        (
            part("d_sun", Role::Solar, 3),
            Hours::new(),
            hours(&[(t(1, 12), 3000.0)]),
        ),
        (
            part("d_battery", Role::Battery, 5),
            hours(&[(t(1, 13), 1000.0)]),
            hours(&[(t(1, 21), 800.0)]),
        ),
    ];
    let mut w = work(from, 3, parts);
    let tz = TimeZone::utc();
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": {
            "electricity": { "tariffs": [{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 },
                "standing_charge": { "amount": 0.5, "per": "day" } }] },
            "electricity_export": { "tariffs": [{ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.1 },
                "standing_charge": { "amount": 0.2, "per": "day" } }] },
        } }),
        false,
    )
    .unwrap();
    w.pricing = tariffs::Pricing::new(&t, tz.clone());
    w.export = tariffs::Pricing::of(&t, tariffs::EXPORT, tz);
    let a = crate::energy::answer_by(&w, Some(&[(w.from, w.to)]), 0);
    let m = &a["months"][0];
    assert!(
        near(wh(m, "produced_wh"), 3000.0) && near(wh(m, "charged_wh"), 1000.0),
        "{a}"
    );
    assert!(
        near(wh(m, "discharged_wh"), 800.0) && m.get("home_wh").is_some(),
        "{a}"
    );
    assert!(near(wh(m, "credit"), 0.15), "{a}");
    assert!(near(wh(m, "fixed_cost"), 3.0 * 0.7), "{a}");
    let net = wh(m, "cost") + wh(m, "fixed_cost") - wh(m, "credit");
    assert!((net - wh(&a, "cost")).abs() < 1e-3, "{a}");
}

/// A charging session on battery energy: the battery charged at noon from
/// 4 kWh of sun and 1 kWh drawn at 0.25, then gave the car 2 kWh in the
/// evening: the session's solar share is the mix's 0.8, and it paid the
/// mix's 0.05 a kWh.
#[test]
fn a_session_on_battery_energy_has_the_mixs_solar_share() {
    let from = at("2026-06-15T00:00:00Z");
    let (noon, evening) = (at("2026-06-15T12:00:00Z"), at("2026-06-15T20:00:00Z"));
    let w = work(
        from,
        1,
        vec![
            (
                part("d_grid", Role::Grid, 1),
                hours(&[(noon, 1000.0)]),
                Hours::new(),
            ),
            (
                part("d_pv", Role::Solar, 3),
                Hours::new(),
                hours(&[(noon, 4000.0)]),
            ),
            (
                part("d_bat", Role::Battery, 5),
                hours(&[(noon, 5000.0)]),
                hours(&[(evening, 2000.0)]),
            ),
            (
                part("d_wallbox", Role::Charger, 7),
                hours(&[(evening, 2000.0)]),
                Hours::new(),
            ),
        ],
    );
    let (steps, with_grid) = session_steps(&w, (evening, evening + HOUR));
    assert!(with_grid && !steps.is_empty(), "{steps:?}");
    let (wh, sun, cost, _, _) = crate::energy::sessions::weigh(&[(evening, HOUR, 2000.0)], &steps);
    assert!(
        (wh - 2000.0).abs() < 1e-9 && (sun / wh - 0.8).abs() < 1e-9,
        "{wh} {sun}"
    );
    assert!((cost / wh * 1000.0 - 0.05).abs() < 1e-9, "{cost}");
}
