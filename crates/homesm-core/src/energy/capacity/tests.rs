//! The capacity fee: the top three hours on different days, the month's
//! highest quarter hour, the fee spread over a month's days, the running
//! hour's projection and its threshold, the steps, a year's fee and the
//! least kW billed; through `GET /energy`: the month's peaks and fee from the
//! rows and the same from the closed days' documents once their 5-minute rows
//! are gone, and no `capacity` without a fee.

use axum::http::StatusCode;
use homesm_base::time::{DAY, MINUTE, parse_rfc3339};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use rusqlite::params;

use super::*;
use crate::api::Principal;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::roles::{PartEnergy, Role};
use crate::model::{FIRST_HOME, Rights};

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// A day of hours `(start, Wh)`.
fn day(d: i64, hours: &[(&str, f64)]) -> DayDrawn {
    DayDrawn {
        day: d,
        hours: hours.iter().map(|(t, x)| (at(t), *x)).collect(),
        quarters: Vec::new(),
    }
}

fn per_kw(x: f64, basis: Basis) -> CapacityFee {
    CapacityFee {
        charge: CapacityCharge::PerKw(x),
        basis,
        per: None,
        min_kw: None,
    }
}

/// November's three days at 7.2, 6.9 and 6.6 kW, one of them with a
/// second high hour, and a lower day.
fn november() -> Vec<DayDrawn> {
    vec![
        day(
            1,
            &[("2026-11-05T17:00:00Z", 7200.0), ("2026-11-05T18:00:00Z", 7100.0)],
        ),
        day(2, &[("2026-11-12T18:00:00Z", 6900.0)]),
        day(3, &[("2026-11-21T17:00:00Z", 6600.0)]),
        day(4, &[("2026-11-22T17:00:00Z", 5000.0)]),
    ]
}

#[test]
fn the_top_three_hours_are_on_different_days() {
    let (peaks, kw) = top3_hours(&november());
    let starts: Vec<i64> = peaks.iter().map(|p| p.start).collect();
    assert_eq!(
        starts,
        vec![
            at("2026-11-05T17:00:00Z"),
            at("2026-11-12T18:00:00Z"),
            at("2026-11-21T17:00:00Z")
        ],
        "the 7.1 kWh hour of the 5th counts once with its day"
    );
    assert!(close(kw, 6.9), "{kw}");
    // A day still missing counts 0.
    let (_, two) = top3_hours(&november()[..2]);
    assert!(close(two, (7.2 + 6.9) / 3.0), "{two}");
}

#[test]
fn the_months_highest_quarter_hour() {
    let mut days = november();
    days[1].quarters = vec![
        (at("2026-10-14T18:15:00Z"), 2100.0),
        (at("2026-10-14T18:30:00Z"), 1900.0),
    ];
    days[2].quarters = vec![(at("2026-10-15T09:00:00Z"), 1500.0)];
    let p = top_quarter_hour(&days).map(|p| (p.start, p.kw));
    assert_eq!(p.map(|x| x.0), Some(at("2026-10-14T18:15:00Z")));
    assert!(close(p.map_or(0.0, |x| x.1), 8.4), "{p:?}");
    let (peaks, kw) = figure(Basis::TopQuarterHourMonth, &days, &[], None);
    assert_eq!(peaks.len(), 1);
    assert!(close(kw, 8.4));
    // Flanders': the mean of this month's and the earlier months' highest
    // quarter hours.
    let before = [
        Peak {
            start: at("2026-08-03T19:00:00Z"),
            kw: 6.0,
        },
        Peak {
            start: at("2026-09-09T08:15:00Z"),
            kw: 7.2,
        },
    ];
    let (peaks, mean) = figure(Basis::Mean12MonthlyPeaks, &days, &before, None);
    assert!(close(mean, (6.0 + 7.2 + 8.4) / 3.0), "{mean}");
    // (Review A.10) With a least kW, each month's peak is raised to it
    // before the mean: 6.0 counts as 7.0.
    let (_, raised) = figure(Basis::Mean12MonthlyPeaks, &days, &before, Some(7.0));
    assert!(close(raised, (7.0 + 7.2 + 8.4) / 3.0), "{raised}");
    let kws: Vec<f64> = peaks.iter().map(|p| p.kw).collect();
    assert_eq!(kws, [8.4, 7.2, 6.0], "the months' peaks, the highest first");
}

#[test]
fn the_fee_spread_over_a_months_days_sums_to_the_months_fee() {
    let first = days_from_civil(2026, 11, 1);
    let list = vec![Tariff {
        valid_from: None,
        price: tariffs::Price::Fixed(0.2),
        standing: None,
        capacity_fee: Some(per_kw(4.2, Basis::Top3HoursMonth)),
        calorific_value: None,
    }];
    let m = month(&list, month_of(first), first + 29, &november(), &[], None).unwrap();
    assert_eq!((m.first, m.last), (first, first + 29));
    let all: Vec<i64> = (first..first + 30).collect();
    let whole = fees(&list, std::slice::from_ref(&m), &all);
    assert!(close(whole[0], 28.98), "{whole:?}");
    let one = fees(&list, std::slice::from_ref(&m), &[first + 3]);
    assert!(close(one[0], 0.966), "{one:?}");
    // A tariff with no fee from the 16th: those days take none.
    let mut two = list.clone();
    two.push(Tariff {
        valid_from: Some(first + 15),
        capacity_fee: None,
        ..list[0].clone()
    });
    let m2 = month(&two, month_of(first), first + 29, &november(), &[], None).unwrap();
    let half = fees(&two, std::slice::from_ref(&m2), &all);
    assert!(close(half[0], 0.966 * 15.0), "{half:?}");
}

#[test]
fn steps_a_year_and_the_least_kw_billed() {
    let steps = CapacityFee {
        charge: CapacityCharge::Steps(vec![(Some(2.0), 83.0), (Some(5.0), 147.0), (None, 415.0)]),
        basis: Basis::Top3HoursMonth,
        per: None,
        min_kw: Some(2.0),
    };
    assert_eq!(month_fee(&steps, 0.5), 83.0, "the least kW, 2, in the first step");
    assert_eq!(month_fee(&steps, 2.0), 83.0, "a step up to its own top");
    assert_eq!(month_fee(&steps, 2.1), 147.0);
    assert_eq!(month_fee(&steps, 9.0), 415.0);
    let yearly = CapacityFee {
        per: Some(Per::Year),
        min_kw: Some(2.5),
        ..per_kw(48.0, Basis::Mean12MonthlyPeaks)
    };
    assert!(close(month_fee(&yearly, 1.0), 2.5 * 48.0 / 12.0));
    assert!(close(billed_kw(&yearly, 3.0), 3.0));
}

#[test]
fn the_running_hour_is_projected_and_the_alert_compares_it_with_the_threshold() {
    // At 14:40, 3.1 kWh so far and 5.4 kW now: 4.9 kW.
    let start = at("2026-11-28T15:00:00Z");
    let now = start + 40 * MINUTE;
    assert!(close(projected(start, start + HOUR, 3100.0, 5400.0, now), 4.9));
    // Returning now: the hour as it is so far.
    assert!(close(projected(start, start + HOUR, 3100.0, -800.0, now), 3.1));
    // The threshold: the lowest of the three highest other days, 6.6, as
    // today's hours so far are below it.
    let mut days = november();
    let today = 28;
    days.push(day(today, &[("2026-11-28T10:00:00Z", 2000.0)]));
    assert!(close(threshold(Basis::Top3HoursMonth, &days, today), 6.6));
    // Every hour that ended today is under the threshold: an alert on the
    // past would not fire; the projection of 6.8 kW is above it, under the
    // 6.9 kW billed, and would raise the bill to (7.2 + 6.9 + 6.8) / 3.
    let list = vec![Tariff {
        valid_from: None,
        price: tariffs::Price::Fixed(0.2),
        standing: None,
        capacity_fee: Some(per_kw(4.2, Basis::Top3HoursMonth)),
        calorific_value: None,
    }];
    let first = days_from_civil(2026, 11, 1);
    let running = Running {
        hour: (start, 4500.0),
        quarter: (start + 30 * MINUTE, 1500.0),
        w: 6900.0,
        today,
        now,
    };
    let m = month(&list, month_of(first), first + 27, &days, &[], Some(running)).unwrap();
    let n = m.now.unwrap();
    assert!(close(n.kw, 6.8), "{n:?}");
    assert!(close(n.threshold_kw, 6.6));
    assert!(n.kw > n.threshold_kw && n.kw < m.kw, "{n:?} {}", m.kw);
    assert!(close(
        top3_hours(&[&days[..], &[day(today, &[("2026-11-28T15:00:00Z", 6800.0)])]].concat()).1,
        (7.2 + 6.9 + 6.8) / 3.0
    ));
    // A day with a higher hour than the third day: its own hour is the
    // threshold.
    days.push(day(today, &[("2026-11-28T11:00:00Z", 6750.0)]));
    assert!(close(threshold(Basis::Top3HoursMonth, &days, today), 6.75));
    // Fewer than three other days: 0.
    assert_eq!(threshold(Basis::Top3HoursMonth, &days[..2], today), 0.0);
    // With phases apart, the phases drawn each above zero, added.
    assert_eq!(drawn_now(Some(500.0), &[1500.0, -1000.0, 0.0], true), 1500.0);
    assert_eq!(drawn_now(Some(500.0), &[1500.0, -1000.0, 0.0], false), 500.0);
    assert_eq!(drawn_now(Some(-300.0), &[], true), 0.0);
}

// ------------------------------------------------------------------ through GET /energy

const MODULE: &str = "zigbee";
/// The moment asked at: the 20th of November in the afternoon.
const NOW: &str = "2026-11-20T14:30:00Z";

fn meter(id: &str) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("energy_meter")])],
    )
    .kind("energy_meter")
    .model("Test")
}

fn value_of(c: &Core, device: &str, value: &str) -> i64 {
    let key = (
        device.to_owned(),
        "main".to_owned(),
        "energy_meter".to_owned(),
        value.to_owned(),
    );
    lock(&c.model).value_id(&key).0
}

/// Writes rows `(value, start, sum)` into `table` (`stat_hour` or
/// `stat_5min`).
async fn rows_in(c: &Arc<Core>, hourly: bool, rows: Vec<(i64, i64, f64)>) {
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let sql = match hourly {
                true => format!(
                    "INSERT OR REPLACE INTO stat_hour (d, value_id, start, mean, sum, last, n, flags)
                     VALUES (?2 / {}, ?1, ?2, NULL, ?3, ?3, 12, 0)",
                    crate::db::HOUR_BUCKET
                ),
                false => format!(
                    "INSERT OR REPLACE INTO stat_5min (q, value_id, start, sum, last, n)
                     VALUES (?2 / {}, ?1, ?2, ?3, ?3, 1)",
                    crate::db::FIVE_BUCKET
                ),
            };
            let mut st = tx.prepare(&sql).map_err(|e| e.to_string())?;
            for (v, start, sum) in rows {
                st.execute(params![v, start, sum]).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

async fn put_tariffs(c: &Arc<Core>, sa: &str, capacity_fee: Option<Json>) {
    let mut t = json!({ "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 } });
    if let Some(f) = capacity_fee {
        t["capacity_fee"] = f;
    }
    let r = call(
        c,
        As::Cookie(sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [t] } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
}

fn query(q: &str) -> super::super::EnergyQuery {
    let map: serde_json::Map<String, Json> = q
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), json!(v)))
        .collect();
    serde_json::from_value(Json::Object(map)).unwrap()
}

async fn figures_of(c: &Arc<Core>, p: &Principal, q: &str, now: i64) -> Json {
    super::super::figures(c, p, &query(q), now)
        .await
        .map_err(|e| e.message)
        .unwrap()
}

/// A home with a grid meter drawing 300 Wh each hour of November up to
/// [`NOW`], with a high hour on four days (two on the 5th), and 5-minute rows
/// of the 19th with a quarter hour of 2.1 kWh: its administrator.
async fn november_home(c: &Arc<Core>) -> (String, Principal) {
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("mains")], true);
    let mains = lock(&c.model)
        .device_id_for(MODULE, "mains")
        .cloned()
        .unwrap_or_default();
    if let Some(d) = lock(&c.model).devices.get_mut(&mains) {
        d.parts.entry("main".into()).or_default().energy = Some(PartEnergy {
            role: Some(Role::Grid),
            ..PartEnergy::default()
        });
    }
    let v = value_of(c, &mains, "imported");
    let high = [
        ("2026-11-05T13:00:00Z", 7200.0),
        ("2026-11-05T14:00:00Z", 7100.0),
        ("2026-11-12T13:00:00Z", 6900.0),
        ("2026-11-15T13:00:00Z", 6600.0),
        ("2026-11-17T13:00:00Z", 5000.0),
    ];
    let now = at(NOW);
    let mut hours = Vec::new();
    let mut t = at("2026-11-01T01:00:00Z") - 2 * HOUR;
    while t + HOUR <= now - now.rem_euclid(HOUR) {
        let x = high.iter().find(|(s, _)| at(s) == t).map_or(300.0, |(_, x)| *x);
        hours.push((v, t, x));
        t += HOUR;
    }
    rows_in(c, true, hours).await;
    let q = at("2026-11-19T18:15:00Z");
    rows_in(c, false, (0..3).map(|i| (v, q + i * 5 * MINUTE, 700.0)).collect()).await;
    let p = crate::pictures::asker(&lock(&c.model), FIRST_HOME, &amy).unwrap();
    (sa, p)
}

#[tokio::test]
async fn the_months_peaks_and_fee_from_the_rows_and_from_the_closed_days() {
    let h = home().await;
    let c = &h.core;
    let (sa, amy) = november_home(c).await;
    put_tariffs(
        c,
        &sa,
        Some(json!({ "per_kw": 4.2, "basis": "top3_hours_month" })),
    )
    .await;
    let now = at(NOW);
    let a = figures_of(c, &amy, "period=month", now).await;
    let cap = &a["capacity"];
    assert_eq!(cap["basis"], "top3_hours_month", "{a}");
    assert_eq!(
        cap["peaks"],
        json!([
            { "start": "2026-11-05T13:00:00.000Z", "kw": 7.2 },
            { "start": "2026-11-12T13:00:00.000Z", "kw": 6.9 },
            { "start": "2026-11-15T13:00:00.000Z", "kw": 6.6 },
        ]),
        "{cap}"
    );
    assert_eq!(cap["kw"], 6.9, "{cap}");
    // The 20 days begun of 30, each 28.98 / 30.
    let days = a["days"].as_array().map_or(0, Vec::len) as f64;
    assert!(
        close(cap["fee"].as_f64().unwrap_or(0.0), 28.98 * days / 30.0),
        "{cap} {days}"
    );
    // Now: the hour running at 13:30, nothing drawn of it yet and no power
    // read, under the third day's 6.6 kW.
    assert_eq!(cap["projected"]["start"], "2026-11-20T14:00:00.000Z", "{cap}");
    assert_eq!(cap["projected"]["kw"], 0.0, "{cap}");
    assert_eq!(cap["threshold_kw"], 6.6, "{cap}");
    // In the net total.
    let fixed = a["fixed_cost"].as_f64().unwrap_or(0.0);
    let net = a["energy_cost"].as_f64().unwrap_or(0.0) + fixed + cap["fee"].as_f64().unwrap_or(0.0);
    assert!((a["cost"].as_f64().unwrap_or(0.0) - net).abs() < 1e-3, "{a}");
    // By month.
    let m = figures_of(c, &amy, "period=month&group=month", now).await;
    assert_eq!(m["months"][0]["capacity_fee"], cap["fee"], "{m}");
    // A local day of it (London's): the month's peaks whatever the
    // period, the day's share.
    let d = figures_of(c, &amy, "from=2026-11-12T00:00:00Z&to=2026-11-13T00:00:00Z", now).await;
    assert_eq!(d["capacity"]["kw"], 6.9, "{d}");
    assert!(close(d["capacity"]["fee"].as_f64().unwrap_or(0.0), 0.966), "{d}");
    assert!(d["capacity"].get("projected").is_none(), "a past day: {d}");
    // What the Energy device reads now: the figure billed, the running
    // hour projected and its threshold.
    let n = now_of(c, FIRST_HOME, now).await.unwrap().unwrap();
    assert!(close(n.billed_kw, 6.9), "{n:?}");
    let r = n.now.unwrap();
    assert_eq!((r.start, r.kw), (at("2026-11-20T14:00:00Z"), 0.0), "{r:?}");
    assert!(close(r.threshold_kw, 6.6), "{r:?}");
    // The days closed: the same figures from their documents.
    super::super::days::roll_at(c, now).await;
    let b = figures_of(c, &amy, "period=month", now).await;
    assert_eq!(b["capacity"], a["capacity"], "{b}");
}

#[tokio::test]
async fn the_highest_quarter_hour_outlives_its_five_minute_rows() {
    let h = home().await;
    let c = &h.core;
    let (sa, amy) = november_home(c).await;
    put_tariffs(
        c,
        &sa,
        Some(json!({ "per_kw": 3.5, "basis": "top_quarter_hour_month" })),
    )
    .await;
    let now = at(NOW);
    let a = figures_of(c, &amy, "period=month", now).await;
    assert_eq!(
        a["capacity"]["peaks"],
        json!([{ "start": "2026-11-19T18:15:00.000Z", "kw": 8.4 }]),
        "{a}"
    );
    // Closed, then its 5-minute rows gone: the stored quarter hour bills it.
    super::super::days::roll_at(c, now).await;
    c.db.call(|dbs| {
        dbs.stats
            .execute("DELETE FROM stat_5min", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let b = figures_of(c, &amy, "period=month", now).await;
    assert_eq!(b["capacity"]["peaks"], a["capacity"]["peaks"], "{b}");
    assert_eq!(b["capacity"]["kw"], 8.4, "{b}");
    // The month closed: its whole fee, 8.4 kW at 3.5.
    let later = at("2026-12-02T11:00:00Z");
    let n = figures_of(
        c,
        &amy,
        "from=2026-11-01T00:00:00Z&to=2026-12-01T00:00:00Z",
        later,
    )
    .await;
    assert!(close(n["capacity"]["fee"].as_f64().unwrap_or(0.0), 29.4), "{n}");
    assert!(n["capacity"].get("projected").is_none(), "{n}");
}

#[tokio::test]
async fn no_capacity_without_a_fee() {
    let h = home().await;
    let c = &h.core;
    let (sa, amy) = november_home(c).await;
    put_tariffs(c, &sa, None).await;
    let a = figures_of(c, &amy, "period=month", at(NOW)).await;
    assert!(a.get("capacity").is_none(), "{a}");
    assert!(a["cost"].as_f64().is_some(), "{a}");
}

/// The home's Energy device gives the capacity fee's figures now:
/// the 6.9 kW billed, the running hour projected and its 6.6 kW threshold,
/// the same as `GET /energy`'s; and the alert before a new peak is listed.
/// Without a fee it gives none, and the alert is not listed.
#[tokio::test]
async fn the_energy_device_gives_the_capacity_peak_its_projection_and_threshold() {
    let h = home().await;
    let c = &h.core;
    let (sa, _) = november_home(c).await;
    super::super::device::ensure(c);
    let listed = |c: &Arc<Core>, sa: &str| {
        let (c, sa) = (c.clone(), sa.to_owned());
        async move {
            let r = call(&c, As::Cookie(&sa), None, "GET", "/energy/alerts", None, &[]).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json["alerts"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a["id"] == "capacity_peak")
        }
    };
    put_tariffs(c, &sa, None).await;
    let f = super::super::device::figures(c, FIRST_HOME, at(NOW))
        .await
        .unwrap();
    assert_eq!(f.capacity, None);
    assert!(!listed(c, &sa).await, "no fee, no alert");
    put_tariffs(
        c,
        &sa,
        Some(json!({ "per_kw": 4.2, "basis": "top3_hours_month" })),
    )
    .await;
    let f = super::super::device::figures(c, FIRST_HOME, at(NOW))
        .await
        .unwrap();
    let cap = f.capacity.unwrap();
    assert!(close(cap.peak_kw, 6.9), "{cap:?}");
    let (start, end, kw, threshold) = cap.running.unwrap();
    assert_eq!(
        (start, end),
        (at("2026-11-20T14:00:00Z"), at("2026-11-20T15:00:00Z"))
    );
    assert!(close(kw, 0.0) && close(threshold, 6.6), "{cap:?}");
    let v = super::super::device::values_of(&f, 0);
    assert!(
        v.contains(&("capacity_peak", homesm_base::Data::Number(6.9))),
        "{v:?}"
    );
    assert!(
        v.contains(&("capacity_threshold", homesm_base::Data::Number(6.6))),
        "{v:?}"
    );
    assert!(listed(c, &sa).await, "with a fee, the alert");
}

/// (Review A.7) One grid part's quarter hours are not netted, as its hours
/// are not: what it returned in a step leaves what it drew there.
#[tokio::test]
async fn one_grid_parts_quarter_hours_are_not_netted() {
    let h = home().await;
    let c = &h.core;
    let (sa, amy) = november_home(c).await;
    put_tariffs(
        c,
        &sa,
        Some(json!({ "per_kw": 3.5, "basis": "top_quarter_hour_month" })),
    )
    .await;
    let mains = lock(&c.model)
        .device_id_for(MODULE, "mains")
        .cloned()
        .unwrap_or_default();
    let out = value_of(c, &mains, "exported");
    let q = at("2026-11-19T18:15:00Z");
    rows_in(
        c,
        false,
        (0..3).map(|i| (out, q + i * 5 * MINUTE, 300.0)).collect(),
    )
    .await;
    let a = figures_of(c, &amy, "period=month", at(NOW)).await;
    assert_eq!(a["capacity"]["kw"], 8.4, "{a}");
}

/// A year's capacity fee on each basis, read with the year's closed days
/// in one walk: each month's share the same as that month asked alone (its
/// days and, with `mean_12_monthly_peaks`, the eleven months before it read
/// for itself); the year's first month with the months before the year,
/// from their documents.
#[tokio::test]
async fn a_years_fee_by_month_is_each_month_asked_alone() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(MODULE, vec![meter("mains")], true);
    let mains = lock(&c.model)
        .device_id_for(MODULE, "mains")
        .cloned()
        .unwrap_or_default();
    if let Some(d) = lock(&c.model).devices.get_mut(&mains) {
        d.parts.entry("main".into()).or_default().energy = Some(PartEnergy {
            role: Some(Role::Grid),
            ..PartEnergy::default()
        });
        d.added = at("2025-06-01T01:00:00Z");
    }
    let v = value_of(c, &mains, "imported");
    // From June 2025 to now: 300 Wh an hour, a high hour and a high quarter
    // hour at noon each day, higher by the day of the month.
    let now = at(NOW);
    let (mut hours, mut fives) = (Vec::new(), Vec::new());
    let mut t = at("2025-06-01T01:00:00Z");
    while t + HOUR <= now - now.rem_euclid(HOUR) {
        let day = t.div_euclid(DAY);
        let noon = t.rem_euclid(DAY) == 12 * HOUR;
        let high = 1000.0 + 37.0 * (day % 31) as f64;
        hours.push((v, t, if noon { high } else { 300.0 }));
        if noon {
            for i in 0..12 {
                let x = if i / 3 == day % 4 { high / 6.0 } else { high / 18.0 };
                fives.push((v, t + i * 5 * MINUTE, x));
            }
        }
        t += HOUR;
    }
    rows_in(c, true, hours).await;
    rows_in(c, false, fives).await;
    super::super::days::roll_at(c, now).await;
    let p = crate::pictures::asker(&lock(&c.model), FIRST_HOME, &amy).unwrap();
    for basis in [
        "top3_hours_month",
        "top_quarter_hour_month",
        "mean_12_monthly_peaks",
    ] {
        let t = tariffs::parse(
            &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
                { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.2 },
                  "capacity_fee": { "per_kw": 4.2, "basis": basis } },
            ] } } }),
            false,
        )
        .unwrap();
        lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
        let y = figures_of(c, &p, "period=year&group=month", now).await;
        let months = y["months"].as_array().cloned().unwrap_or_default();
        assert_eq!(months.len(), 11, "{basis}: {y}");
        for m in &months {
            let (start, end) = (m["start"].as_str().unwrap(), m["end"].as_str().unwrap());
            let alone = figures_of(c, &p, &format!("from={start}&to={end}"), now).await;
            assert!(
                m["capacity_fee"].as_f64().unwrap_or_default() > 0.0,
                "{basis}: {m}"
            );
            assert_eq!(
                m["capacity_fee"], alone["capacity"]["fee"],
                "{basis}, {start}: {alone}"
            );
        }
        // January takes the months before the year, each with its quarter
        // hours: its own and the eleven before it.
        if basis == "mean_12_monthly_peaks" {
            let (start, end) = (
                months[0]["start"].as_str().unwrap(),
                months[0]["end"].as_str().unwrap(),
            );
            let jan = figures_of(c, &p, &format!("from={start}&to={end}"), now).await;
            assert_eq!(
                jan["capacity"]["peaks"].as_array().map(Vec::len),
                Some(8),
                "{jan}"
            );
        }
    }
}
