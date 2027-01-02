//! The headline against a core of its own, on Thursday 26 November 2026 at
//! 14:20 (the home's time zone, Europe/London) and through the API now:
//! less, about (5 % included) and more than the usual, by the cost with a
//! price and by the energy without; the part most above its own usual
//! named, at least 100 Wh and a quarter of the home's rise; a heat pump and
//! a part with a thermostat never named; a part in a child's own room not
//! named to her brother; a person who may not see the whole-home meter
//! given their own parts' figures, and a guest his rooms'; an
//! energy-from-power helper counting a heat pump never named; always on
//! beside the same figure a week before, worked out once a day, and none
//! set beside it from hourly means; nothing compared without a part that
//! has rows; and the first two weeks, with the day it will be known.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, civil_from_days, now_ms, parse_rfc3339};
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::headline;
use super::usual_tests::{MODULE, at, close, day_of, day_rows, device, meters, priced_home, principal, tz};
use crate::api::Principal;
use crate::api::tests::{As, call, person, session};
use crate::core::{Core, lock};
use crate::model::{Place, Right, Rights};

/// Thursday 26 November 2026 at 14:20 in the home's time zone.
const NOW: &str = "2026-11-26T14:20:00Z";

fn fits(v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::tests::conforms(
        &root["components"]["schemas"]["EnergyHeadline"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

fn f(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn instant(v: &Json) -> i64 {
    v.as_str().and_then(parse_rfc3339).unwrap_or_default()
}

/// The headline `p` is given at [`NOW`], as it fits the contract, and to
/// the byte as it is worked out without the usual's days kept
/// (energy/usual_days.rs).
async fn headline_of(c: &Arc<Core>, p: &Principal) -> Json {
    let v = headline::of(c, p, at(NOW)).await.unwrap();
    fits(&v);
    assert_eq!(fresh(c, p, at(NOW)).await, serde_json::to_string(&v).unwrap());
    v
}

/// The headline `p` is given at `now` worked out without the usual's days
/// kept, as text.
async fn fresh(c: &Arc<Core>, p: &Principal, now: i64) -> String {
    super::usual_days::off(true);
    let v = headline::of(c, p, now).await;
    super::usual_days::off(false);
    serde_json::to_string(&v.unwrap()).unwrap()
}

/// Each of the six Thursdays before, `wh` in each hour.
async fn thursdays(c: &Arc<Core>, value: i64, wh: f64) {
    let d = day_of(c, NOW);
    for k in 1..=6 {
        day_rows(c, value, d - 7 * k, |_| Some(wh)).await;
    }
}

/// Today's rows to 14:20: `wh(hour)` for each hour from midnight to the
/// one that runs, which holds what it counted by 14:20.
async fn today(c: &Arc<Core>, value: i64, wh: impl Fn(u32) -> f64) {
    let d = day_of(c, NOW);
    day_rows(c, value, d, |hour| (hour <= 14).then(|| wh(hour))).await;
}

/// The usual Thursday used 100 Wh an hour: 1,433.3 Wh by 14:20. Today used
/// 70 Wh an hour and 23.3 in the hour that runs (30 % less), then about the
/// same (3 % more), then half as much again (more), the plug named; without
/// a price, by the energy alone, where 5 % more is still about and 6 % is
/// more.
#[tokio::test]
async fn less_about_and_more_than_a_usual_thursday() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (plug, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    thursdays(c, v, 100.0).await;
    let usual = 1400.0 + 100.0 / 3.0;

    today(c, v, |hour| if hour < 14 { 70.0 } else { 70.0 / 3.0 }).await;
    let h = headline_of(c, &p).await;
    assert_eq!(instant(&h["day"]), at("2026-11-26T00:00:00Z"), "{h}");
    assert_eq!(h["weekday"], 4, "{h}");
    assert_eq!(instant(&h["until"]), at(NOW), "{h}");
    assert!(close(f(&h, "measured_wh"), 1003.3), "{h}");
    assert!(close(f(&h, "estimated_wh"), 0.0), "{h}");
    assert!(close(f(&h, "cost"), 0.2508), "{h}");
    assert_eq!(h["currency"], "EUR", "{h}");
    let u = &h["usual"];
    assert!(close(f(u, "measured_wh"), 1433.3), "{u}");
    assert!(close(f(u, "cost"), 0.3583), "{u}");
    assert_eq!(u["days"], 6, "{u}");
    // The cost of the hour that runs is read to 4 decimals before its share.
    assert_eq!(
        (&h["change"]["energy"], &h["change"]["direction"]),
        (&json!(-0.3), &json!("less")),
        "{h}"
    );
    assert!((f(&h["change"], "cost") + 0.3).abs() < 0.001, "{h}");
    assert!(h.get("reason").is_none() && h.get("known_from").is_none(), "{h}");

    for (wh, direction) in [(1473.33, "about"), (usual * 1.5, "more")] {
        today(c, v, |hour| if hour < 14 { 100.0 } else { wh - 1400.0 }).await;
        let h = headline_of(c, &p).await;
        assert_eq!(h["change"]["direction"], direction, "{wh}: {h}");
        assert!(
            close(
                f(&h["change"], "energy"),
                ((wh - usual) / usual * 1e4).round() / 1e4
            ),
            "{h}"
        );
    }
    today(c, v, |hour| if hour < 14 { 150.0 } else { 50.0 }).await;
    let h = headline_of(c, &p).await;
    assert_eq!(
        (&h["change"]["energy"], &h["change"]["direction"]),
        (&json!(0.5), &json!("more")),
        "{h}"
    );
    assert!((f(&h["change"], "cost") - 0.5).abs() < 0.001, "{h}");
    // By the whole hours to 14:00: 2,100 Wh against 1,400.
    assert_eq!(
        h["reason"],
        json!({ "device": plug, "part": "main", "more_wh": 700.0, "more_cost": 0.175 }),
        "{h}"
    );

    // Without a price: no cost anywhere, and the direction by the energy.
    lock(&c.model).tariffs.set("p_home", None);
    today(c, v, |hour| if hour < 14 { 70.0 } else { 70.0 / 3.0 }).await;
    let h = headline_of(c, &p).await;
    for k in ["cost", "currency"] {
        assert!(h.get(k).is_none(), "{h}");
    }
    assert!(h["usual"].get("cost").is_none(), "{h}");
    assert_eq!(h["change"], json!({ "energy": -0.3, "direction": "less" }), "{h}");
    // 5 % more is about; 6 % is more.
    for (wh, direction) in [(usual * 1.05, "about"), (usual * 1.06, "more")] {
        today(c, v, |hour| if hour < 14 { 100.0 } else { wh - 1400.0 }).await;
        let h = headline_of(c, &p).await;
        assert_eq!(h["change"]["direction"], direction, "{wh}: {h}");
    }
}

/// A dryer that ran today is the reason, not the heat pump that rose more
/// in the cold; with the dryer quiet again, a heater with a thermostat (of
/// kind `other`) that rose alone is no reason either, and nothing is named.
#[tokio::test]
async fn the_reason_named_and_heating_never() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("dryer", "plug", &["onoff", "energy_meter"]),
            ("pump", "heat_pump", &["energy_meter"]),
            ("heater", "other", &["onoff", "thermostat", "energy_meter"]),
            ("fridge", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let [dryer, pump, heater, fridge] = [0, 1, 2, 3].map(|i| ids[i].clone());
    thursdays(c, dryer.1, 0.0).await;
    thursdays(c, pump.1, 100.0).await;
    thursdays(c, heater.1, 50.0).await;
    thursdays(c, fridge.1, 50.0).await;
    today(c, dryer.1, |hour| if hour == 10 { 1500.0 } else { 0.0 }).await;
    today(c, pump.1, |_| 300.0).await;
    today(c, heater.1, |_| 50.0).await;
    today(c, fridge.1, |_| 50.0).await;
    let h = headline_of(c, &p).await;
    assert_eq!(h["change"]["direction"], "more", "{h}");
    assert_eq!(
        h["reason"],
        json!({ "device": dryer.0, "part": "main", "more_wh": 1500.0, "more_cost": 0.375 }),
        "{h}"
    );

    today(c, dryer.1, |_| 0.0).await;
    today(c, pump.1, |_| 100.0).await;
    today(c, heater.1, |_| 400.0).await;
    let h = headline_of(c, &p).await;
    assert_eq!(h["change"]["direction"], "more", "{h}");
    assert!(h.get("reason").is_none(), "{h}");

    // Only the dryer rose, by 90 Wh, against a usual of 143 Wh: below
    // 100 Wh, it is no reason.
    for (x, wh) in [(&pump, 0.0), (&heater, 0.0), (&fridge, 10.0)] {
        thursdays(c, x.1, wh).await;
        today(c, x.1, |_| wh).await;
    }
    today(c, dryer.1, |hour| if hour == 10 { 90.0 } else { 0.0 }).await;
    let h = headline_of(c, &p).await;
    assert_eq!(h["change"]["direction"], "more", "{h}");
    assert!(h.get("reason").is_none(), "{h}");
}

fn place(c: &Core, id: &str, kind: &str, parent: &str) {
    lock(&c.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: id.into(),
            kind: kind.into(),
            parent: Some(parent.into()),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

/// Mia's console, in her own room, ran 1.5 kWh more than usual; the dryer
/// on the landing 150 Wh more. Mia and Amy, who administers the home, are
/// told it was the console; her brother Leo has the same totals but never
/// the console, and the dryer is not a quarter of the home's rise.
#[tokio::test]
async fn a_part_in_a_childs_room_is_not_named_to_her_brother() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    place(c, "p_up", "floor", "p_home");
    place(c, "p_mia", "room", "p_up");
    let ids = meters(
        c,
        &[
            ("console", "plug", &["onoff", "energy_meter"]),
            ("dryer", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let (console, dryer) = (ids[0].clone(), ids[1].clone());
    {
        let mut m = lock(&c.model);
        m.devices.get_mut(&console.0).unwrap().place = Some("p_mia".into());
        m.devices.get_mut(&dryer.0).unwrap().place = Some("p_up".into());
    }
    let children = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", children(Some("p_mia"))).await;
    let leo = person(c, "leo", children(None)).await;
    crate::groups::settle(c).await.unwrap();
    thursdays(c, console.1, 50.0).await;
    thursdays(c, dryer.1, 0.0).await;
    today(c, console.1, |hour| 50.0 + if hour == 10 { 1500.0 } else { 0.0 }).await;
    today(c, dryer.1, |hour| if hour == 9 { 150.0 } else { 0.0 }).await;

    let all = headline_of(c, &amy).await;
    let mine = headline_of(c, &principal(c, &session(c, &mia))).await;
    let his = headline_of(c, &principal(c, &session(c, &leo))).await;
    for h in [&all, &mine] {
        assert_eq!(h["reason"]["device"], json!(console.0), "{h}");
    }
    assert!(his.get("reason").is_none(), "{his}");
    assert!(!his.to_string().contains(console.0.as_str()), "{his}");
    for k in ["measured_wh", "cost", "usual", "change"] {
        assert_eq!(his[k], all[k], "in his totals: {his}");
    }
}

/// With a mains meter that is the home's grid part, Amy's figures are the
/// meter's; Bo, who may see only the plug, gets the plug's, today and as
/// usual.
#[tokio::test]
async fn without_the_grid_part_ones_own_parts_figures() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("mains", "power_meter", &["energy_meter"]),
            ("plug", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let (mains, plug) = (ids[0].clone(), ids[1].clone());
    let admin = session(c, &amy.person);
    let r = call(
        c,
        As::Cookie(&admin),
        None,
        "PATCH",
        &format!("/devices/{}", mains.0),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(plug.0.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    thursdays(c, mains.1, 1000.0).await;
    thursdays(c, plug.1, 100.0).await;
    today(c, mains.1, |_| 1200.0).await;
    today(c, plug.1, |_| 100.0).await;

    let all = headline_of(c, &amy).await;
    assert!(close(f(&all, "measured_wh"), 18_000.0), "{all}");
    assert!(close(f(&all["usual"], "measured_wh"), 14_333.3), "{all}");
    let his = headline_of(c, &principal(c, &session(c, &bo))).await;
    assert!(close(f(&his, "measured_wh"), 1500.0), "{his}");
    assert!(close(f(&his["usual"], "measured_wh"), 1433.3), "{his}");
    assert_eq!(his["change"]["direction"], "about", "{his}");
    assert!(!his.to_string().contains(mains.0.as_str()), "{his}");
}

/// Always on from the plug's quietest night hours: 30 W over the week
/// before today and 60 W the week before that. It is worked out once a day:
/// a load helper's 12 W (estimated) added now shows on top of both the next
/// day.
#[tokio::test]
async fn always_on_beside_a_week_before() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let d = day_of(c, NOW);
    for back in 0..=16 {
        day_rows(c, v, d - back, |_| Some(if back <= 7 { 30.0 } else { 60.0 })).await;
    }
    let h = headline_of(c, &p).await;
    assert_eq!(instant(&h["third"]["at"]), at("2026-11-19T14:20:00Z"), "{h}");
    let mut third = h["third"].clone();
    third["at"] = Json::Null;
    assert_eq!(
        third,
        json!({ "kind": "always_on", "watts": 30.0, "estimated": false, "before": 60.0, "at": null, "change": -0.5 }),
        "{h}"
    );
    let admin = session(c, &p.person);
    let r = call(
        c,
        As::Cookie(&admin),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "name": "Boiler pump", "type": "load", "watts": 12, "place": "p_hall" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let h = headline_of(c, &p).await;
    assert_eq!(f(&h["third"], "watts"), 30.0, "the same day, as it was: {h}");
    let next = headline::of(c, &p, at(NOW) + DAY).await.unwrap();
    fits(&next);
    let third = &next["third"];
    assert_eq!((f(third, "watts"), f(third, "before")), (42.0, 72.0), "{next}");
    assert_eq!(third["estimated"], true, "{next}");
    assert!(close(f(third, "change"), -0.4167), "{next}");
}

/// A whole-home meter of power keeps its 5-minute rows 10 days, and before
/// them its hourly means stand in, which read higher (90 W where the lowest
/// 5 minutes were 60 W). Always on now rests on 7 days of 5-minute rows; a
/// week before would rest on 3 at most, so it is not set beside it: no
/// before, no change.
#[tokio::test]
async fn a_week_before_from_hourly_means_is_not_set_beside_now() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let mains = meters(
        c,
        &[("mains", "power_meter", &["power_measurement", "energy_meter"])],
    )[0]
    .0
    .clone();
    let s = session(c, &p.person);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PATCH",
        &format!("/devices/{mains}"),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let power = lock(&c.model)
        .value_id(&(mains, "main".into(), "power_measurement".into(), "power".into()))
        .0;
    let now = now_ms();
    let zone = tz(c);
    let today = zone.local_day(now);
    let kept = now - 10 * DAY;
    c.db.call(move |dbs| {
        let e = |e: rusqlite::Error| e.to_string();
        for back in 1..=16 {
            // A day has 23 or 25 hours where the clocks change.
            let midnight = zone.at_day_time(today - back, 0);
            let hours = (zone.at_day_time(today - back + 1, 0) - midnight) / HOUR;
            for hour in 0..hours {
                dbs.stats
                    .execute(
                        "INSERT INTO stat_hour (d, value_id, start, mean, min, max, last, n) VALUES (?2 / 86400000, ?1, ?2, 90, 60, 1000, 90, 12)",
                        params![power, midnight + hour * HOUR],
                    )
                    .map_err(e)?;
            }
            for (hour, mean) in [(3, 60.0), (13, 1000.0)] {
                let start = midnight + hour * HOUR;
                if start >= kept {
                    dbs.stats
                        .execute(
                            "INSERT INTO stat_5min (q, value_id, start, mean, min, max, last, n, flags) VALUES (?2 / 900000, ?1, ?2, ?3, ?3, ?3, ?3, 1, 0)",
                            params![power, start, mean],
                        )
                        .map_err(e)?;
                }
            }
        }
        Ok(())
    })
    .await
    .unwrap();
    let v = headline::of(c, &p, now).await.unwrap();
    fits(&v);
    let third = &v["third"];
    assert_eq!(third["watts"], json!(60.0), "{v}");
    assert_eq!(
        (&third["before"], &third["change"]),
        (&Json::Null, &Json::Null),
        "{v}"
    );
}

/// A home with nothing but a load helper: no part has hourly rows, so
/// nothing is compared, ever: no usual, no day it will be known.
#[tokio::test]
async fn nothing_compared_without_a_part_with_rows() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let s = session(c, &p.person);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "name": "Boiler pump", "type": "load", "watts": 12, "place": "p_hall" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let v = headline_of(c, &p).await;
    assert_eq!(v["usual"], Json::Null, "{v}");
    assert!(v.get("known_from").is_none() && v.get("change").is_none(), "{v}");
}

/// An energy-from-power helper that counts a heat pump's power is the heat
/// pump's energy: it rose by 2 kWh today, and it is never the reason.
#[tokio::test]
async fn a_helper_counting_a_heat_pump_is_never_the_reason() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![device("pump", "heat_pump", &["power_measurement"])],
        true,
    );
    let pump = lock(&c.model).device_id_for(MODULE, "pump").cloned().unwrap();
    let s = session(c, &p.person);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({
            "type": "energy",
            "name": "Energy of the heat pump",
            "inputs": [{ "device": pump, "part": "main", "capability": "power_measurement", "value": "power" }],
        })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let helper = r.json["id"].as_str().unwrap().to_owned();
    let v = {
        let mut m = lock(&c.model);
        let d = m.devices.get(&helper).unwrap();
        let part = d
            .info
            .parts
            .iter()
            .find(|x| d.part_capability(&x.part, "energy_meter").is_some())
            .map(|x| x.part.clone())
            .unwrap();
        m.value_id(&(helper.clone(), part, "energy_meter".into(), "imported".into()))
            .0
    };
    thursdays(c, v, 100.0).await;
    today(c, v, |hour| 100.0 + if hour == 10 { 2000.0 } else { 0.0 }).await;
    let h = headline_of(c, &p).await;
    assert_eq!(h["change"]["direction"], "more", "{h}");
    assert!(h.get("reason").is_none(), "{h}");
}

/// Gus, a guest given the kitchen, sees its kettle alone: his figures are
/// the kettle's, about as usual, and the hall's lamp, which rose by 2 kWh and
/// is the reason for Amy, is nowhere in his.
#[tokio::test]
async fn a_guest_gets_the_figures_of_the_rooms_he_is_given() {
    let (h, amy) = priced_home().await;
    let c = &h.core;
    place(c, "p_kitchen", "room", "p_home");
    let ids = meters(
        c,
        &[
            ("kettle", "plug", &["onoff", "energy_meter"]),
            ("lamp", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let (kettle, lamp) = (ids[0].clone(), ids[1].clone());
    {
        let mut m = lock(&c.model);
        m.devices.get_mut(&kettle.0).unwrap().place = Some("p_kitchen".into());
        m.devices.get_mut(&lamp.0).unwrap().place = Some("p_hall".into());
    }
    let gus = person(
        c,
        "gus",
        Rights {
            places: [("p_kitchen".to_owned(), Right::Control)].into(),
            ..Rights::default()
        },
    )
    .await;
    for x in [&kettle, &lamp] {
        thursdays(c, x.1, 50.0).await;
    }
    today(c, kettle.1, |_| 50.0).await;
    today(c, lamp.1, |hour| 50.0 + if hour == 10 { 2000.0 } else { 0.0 }).await;
    let all = headline_of(c, &amy).await;
    assert_eq!(all["reason"]["device"], json!(lamp.0), "{all}");
    let his = headline_of(c, &principal(c, &session(c, &gus))).await;
    assert!(close(f(&his, "measured_wh"), 750.0), "{his}");
    assert!(close(f(&his["usual"], "measured_wh"), 716.7), "{his}");
    assert_eq!(his["change"]["direction"], "about", "{his}");
    assert!(!his.to_string().contains(lamp.0.as_str()), "{his}");
}

/// `GET /energy/headline` through the API, as it fits the contract.
async fn ask(c: &Arc<Core>, s: &str) -> Json {
    let r = call(c, As::Cookie(s), None, "GET", "/energy/headline", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits(&r.json);
    r.json
}

/// Through the API now: with nothing before, the usual is known in two
/// weeks; with the same weekday a week back, in one.
#[tokio::test]
async fn the_first_weeks_through_the_api() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let s = session(c, &p.person);
    let date = |day: i64| {
        let (y, m, d) = civil_from_days(day);
        format!("{y:04}-{m:02}-{d:02}")
    };
    let now = now_ms();
    let today = tz(c).local_day(now);
    let h = ask(c, &s).await;
    assert_eq!(h["usual"], Json::Null, "{h}");
    assert!(h.get("change").is_none(), "{h}");
    assert_eq!(h["known_from"], date(today + 14), "{h}");
    assert_eq!(h["third"]["kind"], "always_on", "{h}");
    let until = h["until"].as_str().and_then(parse_rfc3339).unwrap();
    assert!((until - now).abs() < HOUR, "{h}");
    assert_eq!(instant(&h["day"]), tz(c).at_day_time(today, 0), "{h}");
    day_rows(c, v, today - 7, |_| Some(100.0)).await;
    let h = ask(c, &s).await;
    assert_eq!(h["known_from"], date(today + 7), "{h}");
}

/// The usual's days kept in memory (energy/usual_days.rs): the six
/// Thursdays are kept by the first headline and read from memory by the
/// next, and never stale: each headline here is, to the byte, the one
/// worked out without them ([`headline_of`]), after rows written into
/// Thursdays, a tariff, a role, Away, the time zone, rows put into a day
/// marked to be made again and the rollup making it, and a move-out.
#[tokio::test]
async fn the_usual_s_days_kept_are_never_stale() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("plug", "plug", &["onoff", "energy_meter"]),
            ("tv", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let (plug, tv) = (ids[0].clone(), ids[1].clone());
    thursdays(c, plug.1, 100.0).await;
    thursdays(c, tv.1, 50.0).await;
    today(c, plug.1, |_| 70.0).await;
    today(c, tv.1, |_| 60.0).await;
    let kept = || lock(&c.history).usual_days.count();
    let first = headline_of(c, &p).await;
    assert_eq!(kept(), 6, "the six Thursdays kept");
    assert_eq!(headline_of(c, &p).await, first, "read from memory");
    assert_eq!(kept(), 6);
    let d = day_of(c, NOW);
    // Rows written into three Thursdays, as the history tells of them.
    for k in 1..=3 {
        day_rows(c, plug.1, d - 7 * k, |_| Some(400.0)).await;
    }
    assert_eq!(kept(), 3, "those Thursdays gone");
    let rows = headline_of(c, &p).await;
    assert_ne!(rows["usual"], first["usual"], "{rows}");
    // The tariffs.
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.3, "EUR", None)));
    let priced = headline_of(c, &p).await;
    assert_ne!(priced["usual"]["cost"], rows["usual"]["cost"], "{priced}");
    // A role: the tv is the home's grid part.
    let admin = session(c, &p.person);
    let r = call(
        c,
        As::Cookie(&admin),
        None,
        "PATCH",
        &format!("/devices/{}", tv.0),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let grid = headline_of(c, &p).await;
    assert_ne!(grid["usual"], priced["usual"], "{grid}");
    // Away on two Thursdays.
    for k in [2, 3] {
        super::usual_tests::mode_at(c, d - 7 * k, 0, homesm_rules::HomeMode::Away).await;
        super::usual_tests::mode_at(c, d - 7 * k + 1, 0, homesm_rules::HomeMode::Home).await;
    }
    let away = headline_of(c, &p).await;
    assert_eq!(away["usual"]["days"], 4, "{away}");
    // Rows put into two Thursdays unseen by the history, the days marked to
    // be made again with them (rows brought in, a fix): read from the rows
    // until the rollup has made it, then kept again.
    let value = tv.1;
    let (from, to) = (tz(c).at_day_time(d - 42, 0), tz(c).at_day_time(d - 34, 0));
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "UPDATE stat_hour SET sum = 900.0, last = 900.0 WHERE value_id = ?1 AND start >= ?2 AND start < ?3",
                params![value, from, to],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    crate::energy::days::redo(c, "p_home", d - 42).await;
    let marked = headline_of(c, &p).await;
    assert_ne!(marked["usual"], away["usual"], "{marked}");
    crate::energy::days::roll_at(c, at(NOW)).await;
    assert_eq!(headline_of(c, &p).await, marked);
    // The time zone.
    {
        let mut m = lock(&c.model);
        m.meta.time_zone = "Europe/London".into();
        m.meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    }
    let london = headline_of(c, &p).await;
    assert_ne!(london["until"], json!(null));
    // A move-out takes the home's days away.
    assert!(kept() > 0);
    lock(&c.history).forget_home("p_home", &std::collections::HashSet::new(), &[]);
    assert_eq!(kept(), 0);
    assert_eq!(headline_of(c, &p).await, london);
}
