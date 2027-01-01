//! Usual against a core of its own, from hourly rows written into
//! `stats.db` as the statistics keep them and the answer of `GET /energy`
//! the person is given: the median of the same weekday over 6 weeks up to
//! the same local clock time, the cut hour pro rata; across a clock change
//! (a day of the 6 on the 23-hour day, and the day asked on it; the 25-hour
//! day; a clock time the clocks skip); known from 2 days, with the day it
//! will be known before; days in Holiday or Away by the record of the
//! modes left out, less than half of the day kept, a day before the record
//! began kept; a day with data, by its rows, kept at 0 Wh, and a day the
//! hub was off left out though constant estimates count in it; in a
//! half-hour zone; a week's usual as the sum of its days', a period that
//! holds today, at most 31 days, and its cost not known when a day has
//! none.

use std::sync::Arc;

use axum::http::{HeaderMap, Method, header};
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use homesm_rules::HomeMode;
use rusqlite::params;

use super::usual::{self, DayFigures, Figure};
use crate::api::Principal;
use crate::api::tests::{Home, home, person, session};
use crate::core::{Core, lock};
use crate::model::Rights;

pub(super) const MODULE: &str = "zigbee";

pub(super) fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

pub(super) fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// A device of the module with one part and its capabilities.
pub(super) fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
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

/// Meters of energy (plugs unless a kind is given) added to the home: their
/// ids in the core and the values their hourly sums are kept under.
pub(super) fn meters(c: &Arc<Core>, list: &[(&str, &str, &[&str])]) -> Vec<(String, i64)> {
    c.module_devices(
        MODULE,
        list.iter()
            .map(|(id, kind, caps)| device(id, kind, caps))
            .collect(),
        true,
    );
    list.iter()
        .map(|(id, _, _)| {
            let mut m = lock(&c.model);
            let d = m.device_id_for(MODULE, id).cloned().unwrap();
            let v = m
                .value_id(&(d.clone(), "main".into(), "energy_meter".into(), "imported".into()))
                .0;
            (d, v)
        })
        .collect()
}

/// The home's time zone.
pub(super) fn tz(c: &Core) -> TimeZone {
    lock(&c.model).meta.tz.clone()
}

/// The local day that holds `t`.
pub(super) fn day_of(c: &Core, t: &str) -> i64 {
    tz(c).local_day(at(t))
}

/// A meter's hourly sums over local day `day`: `wh(local hour)` in each
/// hour of UTC that starts in it (none for no row), replacing what was.
pub(super) async fn day_rows(c: &Arc<Core>, value: i64, day: i64, wh: impl Fn(u32) -> Option<f64>) {
    let tz = tz(c);
    let (from, to) = (tz.at_day_time(day, 0), tz.at_day_time(day + 1, 0));
    let first = from + (HOUR - from.rem_euclid(HOUR)) % HOUR;
    let rows: Vec<(i64, f64)> = (0..)
        .map(|i| first + i * HOUR)
        .take_while(|h| *h < to)
        .filter_map(|h| wh(tz.civil(h).hour).map(|x| (h, x)))
        .collect();
    // As the history tells of every row it writes (energy/usual_days.rs).
    for (start, _) in &rows {
        lock(&c.history).usual_days.written(*start);
    }
    lock(&c.history).usual_days.written(from);
    c.db.call(move |dbs| {
        dbs.stats
            .execute("DELETE FROM stat_hour WHERE value_id = ?1 AND start >= ?2 AND start < ?3", params![value, from, to])
            .map_err(|e| e.to_string())?;
        for (start, sum) in rows {
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, sum, last, n, flags) VALUES (?2 / 86400000, ?1, ?2, ?3, ?3, 1, 0)",
                    params![value, start, sum],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// Who a session is, as a request with its cookie is.
pub(super) fn principal(c: &Core, session: &str) -> Principal {
    let mut h = HeaderMap::new();
    h.insert(
        header::COOKIE,
        format!("{}={session}", crate::api::COOKIE).parse().unwrap(),
    );
    crate::api::principal(c, &h, &Method::GET, None, None)
        .unwrap()
        .unwrap()
}

/// A home at the fixed price of 0.25 EUR a kWh, and its administrator.
pub(super) async fn priced_home() -> (Home, Principal) {
    let h = home().await;
    lock(&h.core.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", None)));
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let p = principal(&h.core, &session(&h.core, &amy));
    (h, p)
}

/// A change of the home's mode in the record, at the local `clock` of
/// local day `day`.
pub(super) async fn mode_at(c: &Arc<Core>, day: i64, clock: i64, mode: HomeMode) {
    let t = usual::moment(&tz(c), day, Some(clock));
    c.db.call(move |dbs| {
        dbs.state
            .execute(
                "INSERT INTO mode_change (home, at, mode) VALUES ('p_home', ?1, ?2)",
                params![t, mode.as_str()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// A local clock time.
pub(super) fn hm(h: i64, m: i64) -> i64 {
    h * HOUR + m * MINUTE
}

async fn of_day(c: &Arc<Core>, p: &Principal, day: i64, clock: Option<i64>) -> usual::DayUsual {
    usual::of_day(c, p, &tz(c), day, clock, homesm_base::time::now_ms())
        .await
        .unwrap()
}

async fn figures(c: &Arc<Core>, p: &Principal, day: i64, clock: Option<i64>) -> DayFigures {
    let until = clock.map(|x| usual::moment(&tz(c), day, Some(x)));
    usual::day_figures(c, p, &tz(c), day, until, homesm_base::time::now_ms())
        .await
        .unwrap()
}

/// Thursday 26 November 2026 at 14:20: the Thursdays of the 6 weeks before
/// used 100 to 600 Wh in each hour to 14:00 and 600 Wh from 14:00 to 15:00
/// (much more after it, and on the Wednesday before and the Thursday a
/// seventh week back, which do not count). Each day's figure is its 14 hours
/// and a third of the hour from 14:00: the usual is the median of the six,
/// the mean of the third and fourth (300 and 400 Wh an hour: 5,100 Wh), at
/// the home's price; the plug's own by the whole hours, 4,900 Wh.
#[tokio::test]
async fn the_median_of_the_same_weekday_over_six_weeks_to_the_same_clock_time() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let plug = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])]);
    let (id, v) = plug[0].clone();
    let d = day_of(c, "2026-11-26T12:00:00Z");
    for k in 1..=6 {
        let e = 100.0 * k as f64;
        day_rows(c, v, d - 7 * k, |hour| {
            Some(match hour {
                0..=13 => e,
                14 => 600.0,
                _ => 10_000.0,
            })
        })
        .await;
    }
    day_rows(c, v, d - 49, |_| Some(50_000.0)).await;
    day_rows(c, v, d - 1, |_| Some(50_000.0)).await;

    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert_eq!(u.kept, (1..=6).map(|k| d - 7 * k).collect::<Vec<_>>());
    let usual = u.usual.unwrap();
    assert_eq!(usual.days, 6);
    assert!(close(usual.home.measured_wh, 5100.0), "{usual:?}");
    assert!(close(usual.home.estimated_wh, 0.0), "{usual:?}");
    assert!(close(usual.home.cost.unwrap(), 1.275), "{usual:?}");
    let (wh, cost) = usual.parts[&(id.clone(), "main".to_owned())];
    assert!(close(wh, 4900.0), "by the whole hours: {usual:?}");
    assert!(close(cost.unwrap(), 1.225), "{usual:?}");

    // One day's own figures: the cut hour's third, and the plug's whole hours.
    let one = figures(c, &p, d - 7, Some(hm(14, 20))).await;
    assert!(close(one.home.wh(), 1400.0 + 200.0), "{one:?}");
    assert!(close(one.parts[&(id, "main".to_owned())].0, 1400.0), "{one:?}");
    assert_eq!(one.currency.as_deref(), Some("EUR"));

    // Of an even number, measured and estimated are the two middle days'
    // mean, and add up to the median.
    let day = |m: f64, e: f64| DayFigures {
        home: Figure {
            measured_wh: m,
            estimated_wh: e,
            cost: None,
        },
        ..DayFigures::default()
    };
    let u = usual::usual_of(&[
        day(100.0, 0.0),
        day(300.0, 100.0),
        day(100.0, 200.0),
        day(900.0, 0.0),
    ])
    .unwrap();
    assert!(
        close(u.home.measured_wh, 200.0) && close(u.home.estimated_wh, 150.0),
        "{u:?}"
    );
    assert_eq!(u.home.cost, None);
}

/// Europe's clocks go forward on Sunday 29 March 2026 (a day of 23 hours)
/// and back on Sunday 25 October (25 hours). Up to 10:00 the 23-hour day
/// has 9 hours and the 25-hour day 11, as the clock says; asked on the day
/// itself the days before meet it at 10:00 all the same; 01:30, which the
/// clocks skip, is 02:00.
#[tokio::test]
async fn the_same_clock_time_across_a_clock_change() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let spring = day_of(c, "2026-03-29T12:00:00Z");
    let autumn = day_of(c, "2026-10-25T12:00:00Z");
    let tz = tz(c);
    assert_eq!(
        usual::moment(&tz, spring, Some(hm(1, 30))),
        at("2026-03-29T01:00:00Z")
    );
    assert_eq!(
        usual::moment(&tz, spring, Some(hm(10, 0))),
        at("2026-03-29T09:00:00Z")
    );
    assert_eq!(
        usual::moment(&tz, autumn, Some(hm(1, 30))),
        at("2026-10-25T00:30:00Z"),
        "the first of the two"
    );

    day_rows(c, v, spring, |_| Some(100.0)).await;
    day_rows(c, v, autumn, |_| Some(100.0)).await;
    assert!(close(
        figures(c, &p, spring, Some(hm(10, 0))).await.home.wh(),
        900.0
    ));
    assert!(close(
        figures(c, &p, autumn, Some(hm(10, 0))).await.home.wh(),
        1100.0
    ));
    assert!(close(figures(c, &p, spring, None).await.home.wh(), 2300.0));
    assert!(close(figures(c, &p, autumn, None).await.home.wh(), 2500.0));
    // At 01:30 that night: the hour to 01:00, and nothing of the next.
    assert!(close(
        figures(c, &p, spring, Some(hm(1, 30))).await.home.wh(),
        100.0
    ));

    // A day of the six on the 23-hour day: it is the median, with its 9
    // hours to 10:00 (80 and 110 Wh an hour on the Sundays before).
    let after = spring + 7;
    day_rows(c, v, spring - 7, |_| Some(80.0)).await;
    day_rows(c, v, spring - 14, |_| Some(110.0)).await;
    let u = of_day(c, &p, after, Some(hm(10, 0))).await.usual.unwrap();
    assert_eq!(u.days, 3);
    assert!(close(u.home.wh(), 900.0), "{u:?}");

    // Asked on the 23-hour day at 10:00: the Sundays before to 10:00, 10
    // hours each.
    for k in 3..=6 {
        day_rows(c, v, spring - 7 * k, |_| Some(100.0)).await;
    }
    let u = of_day(c, &p, spring, Some(hm(10, 0))).await.usual.unwrap();
    assert_eq!(u.days, 6);
    // 800, 1000, 1000, 1000, 1000 and 1100.
    assert!(close(u.home.wh(), 1000.0), "{u:?}");
}

/// The first two weeks: with one Thursday that counted something the usual
/// is not known, and known a week later; with none, two weeks later, as
/// with one from six weeks ago, which will have dropped out; with two it is
/// known. A day with nothing counted all day does not count; one with
/// nothing by the clock time but later on does.
#[tokio::test]
async fn the_first_two_weeks() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let d = day_of(c, "2026-11-26T12:00:00Z");
    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert!(u.usual.is_none() && u.kept.is_empty());
    assert_eq!(usual::known_from(d, &u.kept), d + 14);

    day_rows(c, v, d - 7, |_| Some(100.0)).await;
    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert!(u.usual.is_none());
    assert_eq!(u.kept, vec![d - 7]);
    assert_eq!(usual::known_from(d, &u.kept), d + 7);
    assert_eq!(usual::known_from(d, &[d - 42]), d + 14);
    assert_eq!(usual::known_from(d, &[d - 35]), d + 7);

    // Nothing by 14:20, but rows all day: it has data, at 0 Wh.
    day_rows(c, v, d - 14, |hour| Some(if hour >= 18 { 100.0 } else { 0.0 })).await;
    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert_eq!(u.kept, vec![d - 7, d - 14]);
    let usual = u.usual.unwrap();
    assert_eq!(usual.days, 2);
    assert!(close(usual.home.wh(), (1400.0 + 100.0 / 3.0) / 2.0), "{usual:?}");
}

/// The record of the modes: the Thursday of a week's holiday is left out,
/// as is one spent away from 06:00 to 14:00 (8 of the 14 h 20 min to the
/// clock time); one away from 10:00 to 14:00 is kept, and so is the one
/// six weeks back, before the record began, though its first row says
/// Away the day after.
#[tokio::test]
async fn days_in_holiday_or_away_left_out() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let d = day_of(c, "2026-11-26T12:00:00Z");
    for k in 1..=6 {
        day_rows(c, v, d - 7 * k, |_| Some(100.0 * k as f64)).await;
    }
    mode_at(c, d - 41, 0, HomeMode::Away).await;
    mode_at(c, d - 36, hm(8, 0), HomeMode::Home).await;
    // A week's holiday around the Thursday a week back.
    mode_at(c, d - 10, hm(12, 0), HomeMode::Holiday).await;
    mode_at(c, d - 3, hm(12, 0), HomeMode::Home).await;
    // Away more than half, and less than half, of the time to 14:20.
    mode_at(c, d - 14, hm(6, 0), HomeMode::Away).await;
    mode_at(c, d - 14, hm(14, 0), HomeMode::Home).await;
    mode_at(c, d - 21, hm(10, 0), HomeMode::Away).await;
    mode_at(c, d - 21, hm(14, 0), HomeMode::Home).await;
    // Night does not count.
    mode_at(c, d - 28, 0, HomeMode::Night).await;
    mode_at(c, d - 28, hm(23, 0), HomeMode::Home).await;

    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert_eq!(u.kept, vec![d - 21, d - 28, d - 35, d - 42]);
    let usual = u.usual.unwrap();
    // 300, 400, 500 and 600 Wh an hour: the mean of 400 and 500.
    assert!(close(usual.home.wh(), 450.0 * (14.0 + 1.0 / 3.0)), "{usual:?}");
    // Over the whole day, the Thursday two weeks back was away 8 hours of
    // 24: kept.
    let whole = of_day(c, &p, d, None).await;
    assert_eq!(whole.kept, vec![d - 14, d - 21, d - 28, d - 35, d - 42]);
}

/// The week of Monday 16 November 2026: each day's usual is the median of
/// its weekday's whole days in the 6 weeks before (10 Wh an hour on
/// Mondays, 20 on Tuesdays … 70 on Sundays; Sunday 25 October's 25 hours
/// one of six), and the week's is their sum; not known when a day's is not.
#[tokio::test]
async fn a_week_s_usual_is_the_sum_of_its_days() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (id, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let monday = day_of(c, "2026-11-16T12:00:00Z");
    for back in 1..=42 {
        let day = monday - back;
        let weekday = (day + 3).rem_euclid(7) + 1;
        day_rows(c, v, day, |_| Some(10.0 * weekday as f64)).await;
    }
    let tz = tz(c);
    let week = (tz.at_day_time(monday, 0), tz.at_day_time(monday + 7, 0));
    let now = homesm_base::time::now_ms();
    let u = usual::of_period(c, &p, &tz, week, now).await.unwrap().unwrap();
    let mut sum = 0.0;
    for k in 0..7 {
        sum += of_day(c, &p, monday + k, None).await.usual.unwrap().home.wh();
    }
    assert!(close(sum, 24.0 * 10.0 * 28.0), "{sum}");
    assert!(close(u.home.wh(), sum), "{u:?}");
    assert!(close(u.home.cost.unwrap(), sum * 0.25 / 1000.0), "{u:?}");
    assert!(close(u.parts[&(id, "main".to_owned())].0, sum), "{u:?}");
    assert_eq!(u.days, 6);
    // A week a year before: no day of it is known.
    let before = (tz.at_day_time(monday - 364, 0), tz.at_day_time(monday - 357, 0));
    assert_eq!(usual::of_period(c, &p, &tz, before, now).await.unwrap(), None);
}

/// A day has data when a part counted for the person has an hourly row in
/// it: the console plug stood idle (rows of 0 Wh) on four of the six
/// Thursdays and keeps them, so the usual is 0 Wh by 14:20. On a Thursday
/// the hub was off there are no rows, and the router's constant estimate
/// (counted every hour since the router was added, months ago) does not make
/// it count.
#[tokio::test]
async fn an_idle_plug_keeps_its_day_and_a_day_the_hub_was_off_does_not() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("console", "plug", &["onoff", "energy_meter"]),
            ("tv", "plug", &["onoff", "energy_meter"]),
        ],
    );
    let (console, tv) = (ids[0].1, ids[1].1);
    let d = day_of(c, "2026-11-26T12:00:00Z");
    for k in 1..=4 {
        day_rows(c, console, d - 7 * k, |_| Some(0.0)).await;
    }
    for k in 5..=6 {
        day_rows(c, tv, d - 7 * k, |_| Some(100.0)).await;
    }
    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert_eq!(u.kept, (1..=6).map(|k| d - 7 * k).collect::<Vec<_>>());
    assert!(close(u.usual.unwrap().home.wh(), 0.0));

    // The router draws 12 W all the time, since long before.
    c.module_devices(
        MODULE,
        vec![device("router", "router", &["temperature_measurement"])],
        true,
    );
    let router = lock(&c.model).device_id_for(MODULE, "router").cloned().unwrap();
    let s = crate::api::tests::session(c, &p.person);
    let r = crate::api::tests::call(
        c,
        crate::api::tests::As::Cookie(&s),
        None,
        "PATCH",
        &format!("/devices/{router}"),
        Some(serde_json::json!({ "parts": { "main": { "estimate": { "watts": 12, "constant": true } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{}", r.json);
    lock(&c.model).devices.get_mut(&router).unwrap().added = at("2026-01-01T00:00:00Z");
    // The hub was off on the Thursday a week back: no rows of the console.
    c.db.call(move |dbs| {
        dbs.stats
            .execute("DELETE FROM stat_hour WHERE value_id = ?1", params![console])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    for k in 2..=4 {
        day_rows(c, console, d - 7 * k, |_| Some(0.0)).await;
    }
    let off = figures(c, &p, d - 7, Some(hm(14, 20))).await;
    assert!(
        close(off.home.estimated_wh, 12.0 * (14.0 + 1.0 / 3.0)),
        "constant all day: {off:?}"
    );
    let u = of_day(c, &p, d, Some(hm(14, 20))).await;
    assert_eq!(
        u.kept,
        (2..=6).map(|k| d - 7 * k).collect::<Vec<_>>(),
        "the day the hub was off is left out"
    );
}

/// In India's time zone (UTC+05:30) a day's hours are those of UTC from the
/// first at or after its midnight, 19:00 UTC the day before: by 14:20 local
/// (08:50 UTC) thirteen whole hours and 50 minutes of the next.
#[tokio::test]
async fn in_a_half_hour_zone() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    {
        let mut m = lock(&c.model);
        m.meta.time_zone = "Asia/Kolkata".into();
        m.meta.tz = TimeZone::named("Asia/Kolkata").unwrap();
    }
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let d = day_of(c, "2026-11-26T12:00:00Z");
    for k in 1..=2 {
        day_rows(c, v, d - 7 * k, |_| Some(100.0)).await;
    }
    assert_eq!(
        usual::moment(&tz(c), d, Some(hm(14, 20))),
        at("2026-11-26T08:50:00Z")
    );
    let one = figures(c, &p, d - 7, Some(hm(14, 20))).await;
    assert!(close(one.home.wh(), 1300.0 + 100.0 * 50.0 / 60.0), "{one:?}");
    assert!(close(figures(c, &p, d - 7, None).await.home.wh(), 2400.0));
    let u = of_day(c, &p, d, Some(hm(14, 20))).await.usual.unwrap();
    assert!(close(u.home.wh(), 1300.0 + 100.0 * 50.0 / 60.0), "{u:?}");
}

/// Yesterday and today: yesterday's whole day and today's usual up to now.
#[tokio::test]
async fn a_period_that_holds_today() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let tz = tz(c);
    let now = homesm_base::time::now_ms();
    let today = tz.local_day(now);
    for back in 1..=50 {
        day_rows(c, v, today - back, |_| Some(100.0)).await;
    }
    let period = (tz.at_day_time(today - 1, 0), tz.at_day_time(today + 1, 0));
    let u = usual::of_period(c, &p, &tz, period, now).await.unwrap().unwrap();
    let day = |d: i64, clock: Option<i64>| usual::of_day(c, &p, &tz, d, clock, now);
    let yesterday = day(today - 1, None).await.unwrap().usual.unwrap();
    let so_far = day(today, Some(usual::clock_of(&tz, now)))
        .await
        .unwrap()
        .usual
        .unwrap();
    assert!(
        close(u.home.wh(), yesterday.home.wh() + so_far.home.wh()),
        "{u:?}"
    );
    assert!(u.home.wh() >= yesterday.home.wh(), "{u:?}");
    assert_eq!(u.days, 6);
}

/// A period of 40 days sums its first 31: each is 2,400 Wh as usual.
#[tokio::test]
async fn a_period_s_usual_is_at_most_31_days() {
    let (h, p) = priced_home().await;
    let c = &h.core;
    let (_, v) = meters(c, &[("plug", "plug", &["onoff", "energy_meter"])])[0].clone();
    let tz = tz(c);
    let first = day_of(c, "2026-06-01T12:00:00Z");
    for d in first - 42..first + 40 - 7 {
        day_rows(c, v, d, |_| Some(100.0)).await;
    }
    let period = (tz.at_day_time(first, 0), tz.at_day_time(first + 40, 0));
    let u = usual::of_period(c, &p, &tz, period, homesm_base::time::now_ms())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(usual::MAX_PERIOD_DAYS, 31);
    assert!(close(u.home.wh(), 31.0 * 2400.0), "{u:?}");
}

/// A period's cost: not known when a day with energy has no cost while
/// another has one; a day with no energy and no cost changes nothing.
#[test]
fn a_period_s_cost_is_not_known_when_a_day_has_none() {
    let day = |wh: f64, cost: Option<f64>| usual::Usual {
        home: Figure {
            measured_wh: wh,
            estimated_wh: 0.0,
            cost,
        },
        days: 6,
        parts: Default::default(),
    };
    let t = usual::total(vec![day(100.0, Some(1.0)), day(50.0, None)]).unwrap();
    assert!(close(t.home.wh(), 150.0));
    assert_eq!(t.home.cost, None);
    let t = usual::total(vec![day(100.0, Some(1.0)), day(0.0, None), day(10.0, Some(0.5))]).unwrap();
    assert_eq!(t.home.cost, Some(1.5));
    assert_eq!(usual::total(Vec::new()), None);
}
