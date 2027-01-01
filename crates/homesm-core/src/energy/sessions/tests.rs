//! Charging sessions (energy/sessions.rs): how a session is found from a
//! charger's state, its plug and its power; its energy across resets; its
//! figures weighted by the balance's steps; a page; and through the API a
//! session half from the sun, one over midnight, the running one, and the
//! rows outliving the 5-minute rows.

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, SECOND, format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::json;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::roles::PartEnergy;
use crate::model::{FIRST_HOME, Rights};

const MODULE: &str = "zigbee";

/// A step at `start`, `len` long, its Wh at home `sun` from the sun at
/// `price` a kWh paid, at `g` g a kWh.
fn paid(start: i64, len: i64, sun: f64, price: f64, g: Option<f64>) -> balance::StepPaid {
    balance::StepPaid {
        start,
        len,
        per_wh: [sun, price / 1000.0, 0.3 / 1000.0, g.unwrap_or(0.0) / 1000.0],
        missing: g.is_none(),
    }
}

/// A car that pauses while it stays plugged in charges in one session; the
/// session ends when it is unplugged; without `plugged`, when the state is
/// back to `available`; one that runs has no end.
#[test]
fn a_session_runs_from_charging_to_unplugged() {
    // (t, charging, available)
    let states = [
        (0, false, false),
        (10, true, false),
        (20, false, false),
        (30, true, false),
        (40, false, false),
        (60, false, true),
        (70, true, false),
    ];
    let plugged = [(5, true), (50, false), (65, true)];
    assert_eq!(by_state(&states, &plugged, 100), vec![(10, Some(50)), (70, None)]);
    assert_eq!(by_state(&states, &[], 100), vec![(10, Some(60)), (70, None)]);
    // Charging with no car plugged in starts nothing.
    assert_eq!(by_state(&[(10, true, false)], &[(0, false)], 100), vec![]);
}

/// A charger part known by its power alone: from above 100 W to its last
/// moment above it before 30 minutes below; a pause shorter than that is
/// one session; standby below 100 W is none.
#[test]
fn a_charger_with_no_state_is_followed_by_its_power() {
    let m = MINUTE;
    let readings = [
        (0, Some(40.0)),
        (10 * m, Some(7000.0)),
        (60 * m, Some(50.0)),
        (70 * m, Some(7000.0)),
        (120 * m, Some(60.0)),
        (200 * m, Some(7000.0)),
    ];
    assert_eq!(
        by_power(&readings, 210 * m),
        vec![(10 * m, Some(120 * m)), (200 * m, None)]
    );
    assert_eq!(by_power(&readings[..5], 140 * m), vec![(10 * m, None)]);
    assert_eq!(by_power(&[(0, Some(80.0)), (HOUR, Some(90.0))], 2 * HOUR), vec![]);
}

/// A charger that starts its `session_energy` again with each run: 4,000
/// Wh before a pause and 2,500 Wh after it are 6,500 Wh.
#[test]
fn session_energy_is_added_across_resets() {
    let r = [
        (0, Some(1000.0)),
        (1, Some(4000.0)),
        (2, Some(0.0)),
        (3, Some(2500.0)),
    ];
    assert_eq!(session_energy(&r), Some(6500.0));
    assert_eq!(session_energy(&[]), None);
}

/// Steps half the sun's and half drawn at 0.30: a solar share of 0.5 and
/// 0.15 a kWh, the grid's half only; a session over midnight takes each
/// day's steps; an hour with no intensity is left out of CO₂ and counted.
#[test]
fn a_sessions_figures_are_weighted_by_its_steps() {
    let steps = [
        paid(0, HOUR, 0.5, 0.15, Some(300.0)),
        paid(HOUR, HOUR, 0.5, 0.15, Some(300.0)),
        paid(DAY - HOUR, HOUR, 0.0, 0.18, Some(250.0)),
        paid(DAY, HOUR, 0.0, 0.18, None),
    ];
    let (wh, sun, cost, co2, missing) = weigh(&[(0, HOUR, 3000.0), (HOUR, HOUR, 3000.0)], &steps);
    assert_eq!((wh, sun), (6000.0, 3000.0));
    assert!((cost - 0.9).abs() < 1e-9 && (co2 - 1800.0).abs() < 1e-9 && missing == 0);
    // Over midnight: a 5-minute slot weighs by the step that holds it.
    let (wh, _, cost, co2, missing) = weigh(&[(DAY - HOUR, HOUR, 2000.0), (DAY, 5 * MINUTE, 500.0)], &steps);
    assert_eq!(wh, 2500.0);
    assert!((cost - (0.36 + 0.09)).abs() < 1e-9, "{cost}");
    assert!((co2 - 500.0).abs() < 1e-9 && missing == 1, "{co2} {missing}");
}

/// A page ends at 200 sessions, never between two that started together.
#[test]
fn a_page_never_ends_between_sessions_that_started_together() {
    let row = |t: i64| ("d".to_owned(), "main".to_owned(), t, Some(t + 1), ());
    let rows: Vec<_> = (0..250).rev().map(row).collect();
    let (page, more) = page_of(rows.clone());
    assert_eq!((page.len(), more), (200, true));
    let mut tied = rows;
    tied[200].2 = tied[199].2;
    let (page, more) = page_of(tied);
    assert_eq!((page.len(), more), (199, true));
}

// ------------------------------------------------------------------ through the API

fn id_of(core: &Core, mdev: &str) -> String {
    lock(&core.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn number(id: &str, part: &str, cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, part, cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

fn set_role(c: &Core, device: &str, r: Role) {
    if let Some(d) = lock(&c.model).devices.get_mut(device) {
        d.parts.entry("main".to_owned()).or_default().energy = Some(PartEnergy {
            role: Some(r),
            ..PartEnergy::default()
        });
    }
}

/// A wallbox beside a grid meter and a solar inverter at 0.30 a kWh: a
/// session over a midnight drawn from the grid, one half from the sun the
/// day after (0.5, 0.15 a kWh: 4 kWh cost 0.6), and the one that runs, with
/// no end; the ended ones' rows keep their figures after the 5-minute rows
/// are gone.
#[tokio::test]
async fn sessions_through_the_api() {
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
    let meter = |v: &[&str]| PartCapability::new("energy_meter").with_values(v);
    c.module_devices(
        MODULE,
        vec![
            one("mains", "grid_meter", vec![meter(&["exported"])]),
            one("pv", "solar_inverter", vec![meter(&["exported"])]),
            one(
                "wallbox",
                "ev_charger",
                vec![
                    PartCapability::new("ev_charger").with_values(&["state", "plugged"]),
                    meter(&[]),
                ],
            ),
        ],
        true,
    );
    let (mains, pv, wb) = (id_of(c, "mains"), id_of(c, "pv"), id_of(c, "wallbox"));
    set_role(c, &mains, Role::Grid);
    set_role(c, &pv, Role::Solar);
    set_role(c, &wb, Role::Charger);
    let t = crate::energy::tariffs::fixed(0.3, "EUR", None);
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let now = now_ms();
    let mid = periods::midnight(&tz, tz.local_day(now) - 3);
    let noon = mid + 12 * HOUR;
    let run = roles::hour_of(now) - 2 * HOUR;
    // Each hour's energy: (start, drawn, produced, charged).
    let mut hours = vec![
        (mid - HOUR, 2000.0, 0.0, 2000.0),
        (mid, 2000.0, 0.0, 2000.0),
        (noon, 1000.0, 1000.0, 2000.0),
        (noon + HOUR, 1000.0, 1000.0, 2000.0),
        (run, 1000.0, 0.0, 1000.0),
    ];
    hours.sort_by_key(|x| x.0);
    let (mut drawn, mut produced, mut charged) = (100.0, 100.0, 100.0);
    let readings = |t: i64, d: f64, p: f64, ch: f64| {
        vec![
            number("mains", "main", "energy_meter", "imported", d, t),
            number("mains", "main", "energy_meter", "exported", 0.0, t),
            number("pv", "main", "energy_meter", "exported", p, t),
            number("pv", "main", "energy_meter", "imported", 0.0, t),
            number("wallbox", "main", "energy_meter", "imported", ch, t),
        ]
    };
    let state = |s: &str, t: i64| {
        Reading::new("wallbox", "main", "ev_charger", "state", Data::Text(s.into()))
            .at(t)
            .quality(Quality::Fresh)
    };
    let plugged = |p: bool, t: i64| {
        Reading::new("wallbox", "main", "ev_charger", "plugged", Data::Bool(p))
            .at(t)
            .quality(Quality::Fresh)
    };
    c.module_readings(
        MODULE,
        vec![plugged(false, mid - 3 * HOUR), state("available", mid - 3 * HOUR)],
    );
    c.module_readings(MODULE, readings(mid - 2 * HOUR, drawn, produced, charged));
    for (start, d, p, ch) in hours {
        let mut r = readings(start, drawn, produced, charged);
        if start == mid - HOUR || start == noon || start == run {
            r.extend([plugged(true, start), state("charging", start)]);
        }
        c.module_readings(MODULE, r);
        (drawn, produced, charged) = (drawn + d, produced + p, charged + ch);
        let end = start + HOUR;
        let mut r = readings(end, drawn, produced, charged);
        if end == mid + HOUR || end == noon + 2 * HOUR {
            r.extend([plugged(false, end), state("available", end)]);
        }
        c.module_readings(MODULE, r);
    }
    c.flush(true).await;
    let c2 = c.clone();
    c.db.call(move |dbs| step(&c2, dbs, FIRST_HOME, now))
        .await
        .unwrap();
    let get = async || {
        let q = format!(
            "/energy/sessions?from={}&to={}",
            format_rfc3339(mid - DAY),
            format_rfc3339(now + HOUR)
        );
        let r = call(c, As::Cookie(&sa), None, "GET", &q, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        crate::energy::tests::fits_schema_of("EnergySessions", &r.json);
        r.json
    };
    let a = get().await;
    let list = a["sessions"].as_array().cloned().unwrap_or_default();
    assert_eq!(list.len(), 3, "{a}");
    let (running, sunny, night) = (&list[0], &list[1], &list[2]);
    assert!(
        running.get("end").is_none() && running["wh"] == json!(1000.0),
        "{a}"
    );
    assert_eq!(sunny["wh"], json!(4000.0), "{a}");
    assert_eq!(sunny["solar_share"], json!(0.5), "{a}");
    assert_eq!(
        (&sunny["avg_price"], &sunny["cost"]),
        (&json!(0.15), &json!(0.6)),
        "{a}"
    );
    assert_eq!(sunny["currency"], "EUR");
    assert_eq!(night["start"], json!(format_rfc3339(mid - HOUR)), "{a}");
    assert_eq!(night["end"], json!(format_rfc3339(mid + HOUR)), "{a}");
    assert_eq!(
        (&night["wh"], &night["solar_share"]),
        (&json!(4000.0), &json!(0.0)),
        "{a}"
    );
    assert_eq!(night["cost"], json!(1.2), "{a}");
    // The rows keep their figures after the 5-minute rows are gone.
    crate::purge_stat_5min(c, now + HOUR).await;
    let b = get().await;
    assert_eq!(b["sessions"][1], a["sessions"][1]);
    assert_eq!(b["sessions"][2], a["sessions"][2]);
    // A device with no charger part has none.
    let q = format!(
        "/energy/sessions?from={}&to={}&device={pv}",
        format_rfc3339(mid - DAY),
        format_rfc3339(now)
    );
    let r = call(c, As::Cookie(&sa), None, "GET", &q, None, &[]).await;
    assert_eq!(r.json, json!({ "sessions": [], "more": false }));
    // A redo after the 5-minute and hourly rows are gone keeps the
    // session's energy and steps from its row.
    let charged = lock(&c.model)
        .value_id(&(
            wb.clone(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            "imported".to_owned(),
        ))
        .0;
    let c2 = c.clone();
    c.db.call(move |dbs| {
        dbs.stats
            .execute("DELETE FROM stat_5min WHERE value_id = ?1", [charged])
            .map_err(|e| e.to_string())?;
        dbs.stats
            .execute("DELETE FROM stat_hour WHERE value_id = ?1", [charged])
            .map_err(|e| e.to_string())?;
        let s = Setup::home(&lock(&c2.model), FIRST_HOME);
        redo(&c2, dbs, &s, (noon, noon + 2 * HOUR), now)
    })
    .await
    .unwrap();
    let r = get().await;
    assert_eq!(r["sessions"][1]["wh"], json!(4000.0), "{r}");
    assert_eq!(r["sessions"][1]["cost"], json!(0.6), "{r}");
    // Its rows go with a flat's statistics.
    let n =
        c.db.call(|dbs| delete_home(&dbs.stats, FIRST_HOME))
            .await
            .unwrap();
    assert_eq!(n, 3);
}

// ------------------------------------------------------------------ after the review

/// A dense standby series, read a chunk at a time, never hides the session
/// after it: only the crossings of 100 W are kept.
#[test]
fn a_dense_standby_series_never_hides_a_session() {
    let all: Vec<(i64, Option<f64>)> = (0..25_000)
        .map(|i| (i * 10 * SECOND, Some(50.0 + (i % 7) as f64)))
        .chain((0..100).map(|i| (250_000 * SECOND + i * 10 * SECOND, Some(7000.0))))
        .collect();
    let limit = 10_000;
    let mut points = Vec::new();
    read_chunked(
        |c| Ok(all.iter().filter(|p| p.0 >= c).take(limit).copied().collect()),
        0,
        limit,
        |t, x| crossing(&mut points, (t, x), limit * 10),
    )
    .unwrap();
    assert!(points.len() < 10, "{}", points.len());
    assert_eq!(
        by_power(&points, 300_000 * SECOND),
        vec![(250_000 * SECOND, None)]
    );
}

/// A session that ran when the core started again ends at the charger's
/// last reading before the core stopped; one that ended while it ran ends
/// when it did.
#[test]
fn a_session_ended_while_the_core_was_down_ends_at_its_last_reading() {
    assert_eq!(restart_end(0, 500, 300, Some(200)), 200);
    assert_eq!(restart_end(0, 250, 300, Some(200)), 250);
    assert_eq!(restart_end(400, 500, 300, Some(200)), 500);
}

/// A charger known by its `session_energy` alone gets its figures from the
/// balance's steps: its energy spread over its time.
#[test]
fn session_energy_alone_is_spread_over_its_time() {
    let slots = spread(3000.0, (HOUR / 2, 2 * HOUR));
    assert_eq!(slots.len(), 2);
    assert!((slots[0].2 - 1000.0).abs() < 1e-9 && (slots[1].2 - 2000.0).abs() < 1e-9);
    let steps = [
        paid(0, HOUR, 0.5, 0.2, Some(100.0)),
        paid(HOUR, HOUR, 0.0, 0.3, Some(100.0)),
    ];
    let (wh, sun, cost, _, _) = weigh(&slots, &steps);
    assert_eq!((wh, sun), (3000.0, 500.0));
    assert!((cost - 0.8).abs() < 1e-9);
}

/// A car that gives its position counts only in the home's circle.
#[test]
fn a_car_counts_only_in_the_homes_circle() {
    let circle = Some(((51.51, -0.16), 130.0));
    assert!(in_circle(Some((51.5101, -0.1599)), circle));
    assert!(!in_circle(Some((51.54, -0.10)), circle));
    assert!(!in_circle(None, circle));
}

/// A session is redone with any day it falls in (by overlap, not by its
/// start); a session a package brings keeps its currency, cost and price,
/// never its slots.
#[test]
fn rows_redone_by_overlap_and_brought_whole() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(TABLE).unwrap();
    let f = Figures {
        wh: 6000.0,
        cost: Some(0.9),
        avg_price: Some(0.15),
        currency: Some("EUR".into()),
        slots: vec![(0, HOUR, 6000.0)],
        ..Figures::default()
    };
    let line = package_line(
        "d_box",
        "main",
        DAY - 2 * HOUR,
        DAY + 2 * HOUR,
        Some(&serde_json::to_string(&f).unwrap()),
    );
    assert!(line.get("slots").is_none() && line["currency"] == "EUR", "{line}");
    put_imported(&c, "p_home", &line).unwrap();
    let doc: String = c
        .query_row("SELECT doc FROM energy_session", [], |r| r.get(0))
        .unwrap();
    let back: Figures = serde_json::from_str(&doc).unwrap();
    assert_eq!(
        (back.cost, back.avg_price, back.currency.as_deref()),
        (Some(0.9), Some(0.15), Some("EUR"))
    );
    // The second day alone holds it by its end.
    let n: i64 = c
        .query_row(
            &format!("SELECT count(*) FROM ({})", ENDED_SQL.replace("LIMIT ?4", "")),
            rusqlite::params!["p_home", DAY, 2 * DAY],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

/// A running session's row is followed from its own start whatever its
/// age: one started 12 days ago ends when the car is unplugged.
#[tokio::test]
async fn a_running_session_older_than_the_history_ends_when_the_car_does() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "wallbox",
                vec![Identifier::new("zigbee_ieee", "wallbox")],
                Availability::Online,
                vec![Part::new(
                    "main",
                    vec![
                        PartCapability::new("ev_charger").with_values(&["state", "plugged"]),
                        PartCapability::new("energy_meter").with_values(&[]),
                    ],
                )],
            )
            .kind("ev_charger")
            .model("Test"),
        ],
        true,
    );
    let wb = id_of(c, "wallbox");
    set_role(c, &wb, Role::Charger);
    let now = now_ms();
    let (start, end) = (now - 12 * DAY, now - HOUR);
    let (w2, h2) = (wb.clone(), FIRST_HOME.to_owned());
    c.db.call(move |dbs| {
        dbs.stats
            .execute(START_SQL, rusqlite::params![h2, w2, "main", start])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    c.module_readings(
        MODULE,
        vec![
            Reading::new("wallbox", "main", "ev_charger", "plugged", Data::Bool(false))
                .at(end)
                .quality(Quality::Fresh),
            Reading::new(
                "wallbox",
                "main",
                "ev_charger",
                "state",
                Data::Text("available".into()),
            )
            .at(end)
            .quality(Quality::Fresh),
        ],
    );
    c.flush(true).await;
    let c2 = c.clone();
    c.db.call(move |dbs| step(&c2, dbs, FIRST_HOME, now))
        .await
        .unwrap();
    let rows: Vec<(i64, Option<i64>)> =
        c.db.call(|dbs| {
            let mut st = dbs
                .stats
                .prepare("SELECT start, end_at FROM energy_session")
                .map_err(|e| e.to_string())?;
            let r = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(r)
        })
        .await
        .unwrap();
    assert_eq!(rows, vec![(start, Some(end))]);
}
