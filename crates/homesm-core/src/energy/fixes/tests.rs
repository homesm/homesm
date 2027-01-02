//! Correcting an hour through the API: `zero` and `spread` change the
//! energy and the cost, `wrong` keeps the energy and flags it, an undo puts
//! the rows back to the bit, the running hour and a spread of more than 7
//! days refused, a restart keeps the fix and the seeds, the history never
//! writes over a corrected hour, who fixes and who sees, the package and a
//! flat's move-out.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use rusqlite::OptionalExtension;

use super::*;
use crate::api::tests::{As, PASSWORD, call, home, person, session};
use crate::model::Rights;

const MODULE: &str = "zigbee";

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

/// A plug's meter counting 100 Wh in each of `hours` hours from `first`:
/// the hours from `first` are written, the last one runs.
fn plug_readings(first: i64, hours: i64) -> Vec<Reading> {
    (0..=hours)
        .map(|i| {
            Reading::new(
                "plug",
                "main",
                "energy_meter",
                "imported",
                Data::Number(1000.0 + 100.0 * i as f64),
            )
            .at(first + i * HOUR - 30 * MINUTE)
            .quality(Quality::Fresh)
        })
        .collect()
}

async fn ask(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Json) {
    let r = call(c, As::Cookie(s), None, method, path, body, &[]).await;
    (r.status, r.json)
}

fn fixed(per_unit: f64) -> Json {
    json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
        { "valid_from": null, "price": { "kind": "fixed", "per_unit": per_unit } }
    ] } } })
}

/// 13 October in London (UTC+1): 24 hours of 100 Wh from 22:00 UTC the
/// day before, 21:00 UTC running.
const FIRST: &str = "2026-10-12T23:00:00Z";

/// A home whose plug counted 100 Wh an hour for 24 hours from [`FIRST`] at
/// 0.25 a kWh; Amy administers it. Answers Amy's session and the plug.
async fn plug_home(h: &crate::api::tests::Home) -> (String, String) {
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
    c.module_readings(MODULE, plug_readings(at(FIRST), 24));
    c.flush(true).await;
    let (st, v) = ask(c, &s, "PUT", "/energy/tariffs", Some(fixed(0.25))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    (s, plug)
}

fn value_of(c: &Core, plug: &str) -> i64 {
    lock(&c.model).value_ids[&(
        plug.to_owned(),
        "main".to_owned(),
        METER.0.to_owned(),
        METER.1.to_owned(),
    )]
}

async fn energy(c: &Arc<Core>, s: &str, from: &str, to: &str) -> Json {
    let (st, v) = ask(c, s, "GET", &format!("/energy?from={from}&to={to}"), None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

async fn fix(c: &Arc<Core>, s: &str, body: Json) -> Json {
    let (st, v) = ask(c, s, "POST", "/energy/fixes", Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    v
}

fn close(v: &Json, x: f64) -> bool {
    v.as_f64().is_some_and(|y| (y - x).abs() < 1e-9)
}

/// Every column of a value's hourly rows from `from` to `to`, floats by
/// their bits, and its pointers in `stat_run`.
async fn rows_and_run(c: &Arc<Core>, value: i64, from: i64, to: i64) -> (Vec<String>, String) {
    c.db.call(move |dbs| {
        let mut st = dbs
            .stats
            .prepare(
                "SELECT start, mean, min, max, sum, last, n, flags, high FROM stat_hour
                     WHERE value_id = ?1 AND start >= ?2 AND start < ?3 ORDER BY start",
            )
            .unwrap();
        let bits = |x: Option<f64>| x.map(f64::to_bits);
        let rows = st
            .query_map(params![value, from, to], |r| {
                Ok(format!(
                    "{} {:?} {:?} {:?} {:?} {:?} {:?} {} {:?}",
                    r.get::<_, i64>(0)?,
                    bits(r.get(1)?),
                    bits(r.get(2)?),
                    bits(r.get(3)?),
                    bits(r.get(4)?),
                    bits(r.get(5)?),
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, i64>(7)?,
                    bits(r.get(8)?),
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let run: String = dbs
            .stats
            .query_row(
                "SELECT coalesce(start, -1) || ' ' || coalesce(run, '') || ' ' || coalesce(h_start, -1)
                     FROM stat_run WHERE value_id = ?1",
                [value],
                |r| r.get(0),
            )
            .unwrap_or_default();
        Ok((rows, run))
    })
    .await
    .unwrap()
}

/// The EnergyFix schema of the contract holds a fix as answered.
fn fits(v: &Json) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let schema = &root["components"]["schemas"]["EnergyFix"];
    for k in schema["required"].as_array().unwrap() {
        assert!(v.get(k.as_str().unwrap()).is_some(), "{k} missing: {v}");
    }
    for k in v.as_object().unwrap().keys() {
        assert!(schema["properties"].get(k).is_some(), "{k} not in the contract");
    }
}

/// `zero` takes an hour's 100 Wh and its 0.025 out of the day, flagged
/// `corrected`; `spread` moves energy across the hours asked, and so its
/// cost; a closed day's document is made again with the fix.
#[tokio::test]
async fn zero_and_spread_change_the_energy_and_the_cost() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let day = ("2026-10-12T23:00:00Z", "2026-10-13T23:00:00Z");
    let before = energy(c, &s, day.0, day.1).await;
    assert!(
        close(&before["measured_wh"], 2400.0) && close(&before["cost"], 0.6),
        "{before}"
    );
    assert!(before.get("flags").is_none(), "{before}");
    let v = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T06:00:00Z", "action": "zero" }),
    )
    .await;
    fits(&v);
    assert!(v["id"].as_str().is_some_and(|i| i.starts_with("ef_")), "{v}");
    assert_eq!(
        v["hours"],
        json!([{ "start": "2026-10-13T06:00:00.000Z", "wh_before": 100.0, "wh_after": 0.0 }]),
        "{v}"
    );
    assert_eq!(v["by"], "u_amy", "{v}");
    let after = energy(c, &s, day.0, day.1).await;
    assert!(
        close(&after["measured_wh"], 2300.0) && close(&after["cost"], 0.575),
        "{after}"
    );
    assert_eq!(after["flags"], json!({ "corrected": 1 }), "{after}");
    // Spread: 06:00's 100 Wh over 06:00 to 10:00, 25 Wh each, so 06:00 and
    // 07:00 hold 150 Wh where they held 200.
    let two = ("2026-10-13T07:00:00Z", "2026-10-13T09:00:00Z");
    let before = energy(c, &s, two.0, two.1).await;
    assert!(
        close(&before["measured_wh"], 200.0) && close(&before["cost"], 0.05),
        "{before}"
    );
    let v = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T07:00:00Z", "action": "spread",
                "spread_from": "2026-10-13T07:00:00Z", "spread_to": "2026-10-13T11:00:00Z" }),
    )
    .await;
    fits(&v);
    let after: Vec<(f64, f64)> = v["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["wh_before"].as_f64().unwrap(), x["wh_after"].as_f64().unwrap()))
        .collect();
    assert_eq!(
        after,
        vec![(100.0, 25.0), (100.0, 125.0), (100.0, 125.0), (100.0, 125.0)]
    );
    let now = energy(c, &s, two.0, two.1).await;
    assert!(
        close(&now["measured_wh"], 150.0) && close(&now["cost"], 0.0375),
        "{now}"
    );
    assert_eq!(now["flags"], json!({ "corrected": 2 }), "{now}");
    // The whole day keeps its energy: spread moves it, zero took 100.
    let all = energy(c, &s, day.0, day.1).await;
    assert!(close(&all["measured_wh"], 2300.0), "{all}");
    assert_eq!(all["flags"], json!({ "corrected": 5 }), "{all}");
}

/// A closed day's document is made again from the first day a fix
/// changes: three days read from their documents give the fix.
#[tokio::test]
async fn a_fix_makes_its_days_again() {
    let h = home().await;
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
    c.module_readings(MODULE, plug_readings(at(FIRST), 80));
    c.flush(true).await;
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    let now = now_ms();
    crate::energy::days::roll_at(c, now).await;
    let days = ("2026-10-12T23:00:00Z", "2026-10-15T23:00:00Z");
    let before = energy(c, &s, days.0, days.1).await;
    assert!(close(&before["measured_wh"], 7200.0), "{before}");
    fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-14T06:00:00Z", "action": "zero" }),
    )
    .await;
    let marked: Option<i64> =
        c.db.call(|dbs| {
            Ok(dbs
                .stats
                .query_row("SELECT from_day FROM energy_redo", [], |r| r.get(0))
                .optional()
                .unwrap())
        })
        .await
        .unwrap();
    let tz = lock(&c.model).tz_of(crate::model::FIRST_HOME).clone();
    assert_eq!(
        marked,
        Some(tz.local_day(at("2026-10-14T06:00:00Z"))),
        "its day marked"
    );
    crate::energy::days::roll_at(c, now).await;
    let after = energy(c, &s, days.0, days.1).await;
    assert!(close(&after["measured_wh"], 7100.0), "{after}");
    assert_eq!(after["flags"], json!({ "corrected": 1 }), "{after}");
}

/// `wrong` keeps the hour's energy and flags it, in `GET /energy` and on
/// the history's point; listed newest first for whoever sees the device.
#[tokio::test]
async fn wrong_keeps_the_energy_and_flags_it() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let v = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T04:00:00Z", "action": "wrong" }),
    )
    .await;
    assert_eq!(v["hours"][0]["wh_before"], v["hours"][0]["wh_after"], "{v}");
    let day = energy(c, &s, "2026-10-12T23:00:00Z", "2026-10-13T23:00:00Z").await;
    assert!(close(&day["measured_wh"], 2400.0), "{day}");
    assert_eq!(day["flags"], json!({ "corrected": 1 }), "{day}");
    // The CSV's row of the hour names the flag.
    let csv = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/energy/export?from=2026-10-13T04:00:00Z&to=2026-10-13T05:00:00Z",
        None,
        &[],
    )
    .await;
    assert_eq!(csv.status, StatusCode::OK, "{}", csv.text);
    assert!(
        csv.text.lines().nth(1).is_some_and(|l| l.ends_with(",corrected")),
        "{}",
        csv.text
    );
    let (st, series) = ask(
        c,
        &s,
        "GET",
        &format!(
            "/history/samples?device={plug}&part=main&capability=energy_meter&value=imported&from=2026-10-13T04:00:00Z&to=2026-10-13T04:00:00Z&resolution=1h"
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{series}");
    assert_eq!(
        series["points"],
        json!([[at("2026-10-13T04:00:00Z"), 100.0, ["corrected"]]]),
        "{series}"
    );
    let second = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T05:00:00Z", "action": "zero" }),
    )
    .await;
    let (st, list) = ask(c, &s, "GET", &format!("/energy/fixes?device={plug}"), None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    let (a, b) = (v["id"].as_str().unwrap(), second["id"].as_str().unwrap());
    let newest_first = if v["at"] == second["at"] {
        let mut x = vec![a, b];
        x.sort_by(|p, q| q.cmp(p));
        x
    } else {
        vec![b, a]
    };
    assert_eq!(ids, newest_first, "{list}");
    let (_, some) = ask(
        c,
        &s,
        "GET",
        &format!("/energy/fixes?device={plug}&from=2026-10-13T05:00:00Z&to=2026-10-13T06:00:00Z"),
        None,
    )
    .await;
    assert_eq!(some.as_array().map(Vec::len), Some(1), "{some}");
    // An hour corrected takes no second fix.
    let (st, e) = ask(
        c,
        &s,
        "POST",
        "/energy/fixes",
        Some(
            json!({ "device": plug, "part": "main", "start": "2026-10-13T03:00:00Z", "action": "spread",
                     "spread_from": "2026-10-13T03:00:00Z", "spread_to": "2026-10-13T05:00:00Z" }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains(a), "{e}");
}

/// Undone, every hour a fix changed is as it was to the bit, an hour it
/// wrote that had no row gone, the flag gone; recorded as made and undone.
#[tokio::test]
async fn an_undo_puts_the_hours_back_to_the_bit() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let v = value_of(c, &plug);
    // A figure no short decimal holds.
    let odd = 100.0 + 0.1 + 0.2;
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "UPDATE stat_hour SET sum = ?1, high = ?1 / 3 WHERE value_id = ?2 AND start = ?3",
                params![odd, v, at("2026-10-13T00:00:00Z")],
            )
            .unwrap();
        Ok(())
    })
    .await
    .unwrap();
    let (from, to) = (at("2026-10-12T19:00:00Z"), at("2026-10-13T03:00:00Z"));
    let before = rows_and_run(c, v, from, to).await;
    // Spread back over two hours before the meter's first (21:00 holds
    // its first reading, 0 Wh).
    let f = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T00:00:00Z", "action": "spread",
                "spread_from": "2026-10-12T20:00:00Z", "spread_to": "2026-10-13T02:00:00Z" }),
    )
    .await;
    assert_eq!(f["hours"].as_array().map(Vec::len), Some(6), "{f}");
    assert_eq!(f["hours"][0]["wh_before"], json!(0.0), "{f}");
    let fixed = rows_and_run(c, v, from, to).await;
    assert_eq!(fixed.0.len(), before.0.len() + 2, "two hours written: {fixed:?}");
    assert_eq!(fixed.1, before.1, "the newest row and its run stay");
    let first: Option<i64> =
        c.db.call(move |dbs| {
            Ok(dbs
                .stats
                .query_row("SELECT h_first FROM stat_run WHERE value_id = ?1", [v], |r| {
                    r.get(0)
                })
                .unwrap())
        })
        .await
        .unwrap();
    assert_eq!(
        first,
        Some(at("2026-10-12T20:00:00Z")),
        "the oldest row can be there"
    );
    let id = f["id"].as_str().unwrap();
    let (st, _) = ask(c, &s, "DELETE", &format!("/energy/fixes/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        rows_and_run(c, v, from, to).await,
        before,
        "as it was, to the bit"
    );
    let (st, _) = ask(c, &s, "DELETE", &format!("/energy/fixes/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let what: Vec<String> =
        c.db.call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT what FROM change WHERE what LIKE 'energy_fix.%' ORDER BY id")
                .unwrap();
            Ok(st
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect())
        })
        .await
        .unwrap();
    assert_eq!(what, vec!["energy_fix.added", "energy_fix.removed"]);
}

/// The running hour, a spread that reaches it, an hour of no row, a spread
/// of more than 7 days and a fix of an estimate are refused.
#[tokio::test]
async fn what_is_refused() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let refused = |body: Json| {
        let (c, s) = (c.clone(), s.clone());
        async move {
            let (st, e) = ask(&c, &s, "POST", "/energy/fixes", Some(body)).await;
            (st, e["error"]["field"].as_str().map(str::to_owned), e)
        }
    };
    // The running hour: written by the flush, but still running.
    let (st, _, e) =
        refused(json!({ "device": plug, "part": "main", "start": "2026-10-13T22:00:00Z", "action": "zero" }))
            .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let (st, _, e) = refused(
        json!({ "device": plug, "part": "main", "start": "2026-10-13T20:00:00Z",
        "action": "spread", "spread_from": "2026-10-13T20:00:00Z", "spread_to": "2026-10-13T23:00:00Z" }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    // Not written, and no whole hour.
    let (st, field, e) =
        refused(json!({ "device": plug, "part": "main", "start": "2026-10-11T06:00:00Z", "action": "zero" }))
            .await;
    assert_eq!(
        (st, field.as_deref()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/start")),
        "{e}"
    );
    let (st, field, _) =
        refused(json!({ "device": plug, "part": "main", "start": "2026-10-13T06:30:00Z", "action": "zero" }))
            .await;
    assert_eq!(
        (st, field.as_deref()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/start"))
    );
    // More than 7 days.
    let (st, field, e) = refused(
        json!({ "device": plug, "part": "main", "start": "2026-10-13T06:00:00Z",
        "action": "spread", "spread_from": "2026-10-06T05:00:00Z", "spread_to": "2026-10-13T07:00:00Z" }),
    )
    .await;
    assert_eq!(
        (st, field.as_deref()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/spread_to")),
        "{e}"
    );
    // A lamp with no meter.
    c.module_devices(MODULE, vec![device("lamp", "light", &["onoff"])], false);
    let lamp = lock(&c.model).device_id_for(MODULE, "lamp").cloned().unwrap();
    let (st, field, e) =
        refused(json!({ "device": lamp, "part": "main", "start": "2026-10-13T06:00:00Z", "action": "zero" }))
            .await;
    assert_eq!(
        (st, field.as_deref()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/part")),
        "{e}"
    );
    // Nothing was written.
    let (_, list) = ask(c, &s, "GET", &format!("/energy/fixes?device={plug}"), None).await;
    assert_eq!(list, json!([]));
}

/// An hour that ended waits for the history's next write: refused until it
/// is written.
#[tokio::test]
async fn an_hour_waiting_for_the_write_is_refused() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    // The next hour's reading closes 21:00, which waits for the write.
    c.module_readings(
        MODULE,
        vec![
            Reading::new("plug", "main", "energy_meter", "imported", Data::Number(3500.0))
                .at(at("2026-10-13T23:30:00Z"))
                .quality(Quality::Fresh),
        ],
    );
    let body = json!({ "device": plug, "part": "main", "start": "2026-10-13T22:00:00Z", "action": "zero" });
    let (st, e) = ask(c, &s, "POST", "/energy/fixes", Some(body.clone())).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    c.flush(false).await;
    fix(c, &s, body).await;
}

/// A restart keeps the fix, as its row is in `stat_hour`, and the seeds
/// the history goes on from are the same as without it; the history's own
/// write of a corrected hour leaves it as the fix wrote it.
#[tokio::test]
async fn a_restart_keeps_the_fix_and_the_seeds() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let v = value_of(c, &plug);
    let seeds = |c: Arc<Core>| async move {
        let s =
            c.db.call(move |dbs| crate::history::read_seeds(dbs, &[v]))
                .await
                .unwrap();
        format!("{:?} {:?}", s.rows, s.runs)
    };
    let before = seeds(c.clone()).await;
    let f = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T21:00:00Z", "action": "zero" }),
    )
    .await;
    assert_eq!(seeds(c.clone()).await, before, "the seeds are untouched");
    let c2 = Core::open(c.cfg.clone()).await.unwrap();
    let v2 = value_of(&c2, &plug);
    let row: (f64, i64) = c2
        .db
        .call(move |dbs| {
            Ok(dbs
                .stats
                .query_row(
                    "SELECT sum, flags FROM stat_hour WHERE value_id = ?1 AND start = ?2",
                    params![v2, at("2026-10-13T21:00:00Z")],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap())
        })
        .await
        .unwrap();
    assert_eq!(row, (0.0, i64::from(flag::CORRECTED)), "the fix after a restart");
    let kept = c2
        .db
        .call(|dbs| read_all(&dbs.home, crate::model::FIRST_HOME))
        .await
        .unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].json(), f);
    drop(c2);
    // The history writing the hour again (as after a start, from the
    // stored row) leaves it as the fix wrote it.
    let mut hours = vec![(
        true,
        StatRow {
            value_id: v,
            start: at("2026-10-13T21:00:00Z"),
            sum: Some(100.0),
            last: Some(3300.0),
            n: Some(1),
            ..StatRow::default()
        },
    )];
    hours.push((
        true,
        StatRow {
            value_id: v,
            start: at("2026-10-13T20:00:00Z"),
            sum: Some(7.0),
            last: Some(3200.0),
            n: Some(1),
            ..StatRow::default()
        },
    ));
    c.db.call(move |dbs| {
        let p = crate::history::Pending::of_stats(hours);
        crate::history::History::flush_at(p, dbs, now_ms()).map_err(|e| e.0)
    })
    .await
    .unwrap();
    let (rows, _) = rows_and_run(c, v, at("2026-10-13T20:00:00Z"), at("2026-10-13T22:00:00Z")).await;
    assert!(
        rows[0].contains(&format!("{:?}", Some(7.0f64.to_bits()))),
        "{rows:?}"
    );
    assert!(
        rows[1].contains(&format!("{:?}", Some(0.0f64.to_bits()))) && rows[1].contains(" 4096 "),
        "the corrected hour stays: {rows:?}"
    );
}

/// Configure to fix and undo, see to list; a person who does not see the
/// device sees nothing of it.
#[tokio::test]
async fn who_fixes_and_who_sees() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let body = json!({ "device": plug, "part": "main", "start": "2026-10-13T06:00:00Z", "action": "zero" });
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::Control,
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let (st, _) = ask(c, &sb, "POST", "/energy/fixes", Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "control is not configure");
    let f = fix(c, &s, body).await;
    let (st, list) = ask(c, &sb, "GET", &format!("/energy/fixes?device={plug}"), None).await;
    assert_eq!(
        (st, list.as_array().map(Vec::len)),
        (StatusCode::OK, Some(1)),
        "{list}"
    );
    let (st, _) = ask(
        c,
        &sb,
        "DELETE",
        &format!("/energy/fixes/{}", f["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::None,
            ..Rights::default()
        },
    )
    .await;
    let sc = session(c, &cy);
    let (st, _) = ask(c, &sc, "GET", &format!("/energy/fixes?device={plug}"), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let dee = person(
        c,
        "dee",
        Rights {
            home: Right::None,
            devices: [(plug.clone(), Right::Configure)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sd = session(c, &dee);
    let (st, _) = ask(
        c,
        &sd,
        "DELETE",
        &format!("/energy/fixes/{}", f["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "configure for the device");
}

/// A home's package carries its fixes, a line each, and its hours' rows
/// with their flags; the fix and its flag come in with the package.
#[tokio::test]
async fn the_package_carries_fixes() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let f = fix(
        c,
        &s,
        json!({ "device": plug, "part": "main", "start": "2026-10-13T06:00:00Z", "action": "zero" }),
    )
    .await;
    let r = call(
        c,
        As::Cookie(&s),
        Some("127.0.0.1"),
        "GET",
        "/package?history=true",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let lines: Vec<Json> = r
        .text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let line = lines
        .iter()
        .find_map(|l| l.get("energy_fix"))
        .expect("the fix's line");
    let back = Fix::of(&line["document"]).expect("read back as the package brings it in");
    assert_eq!(back.json(), f);
    let hour = at("2026-10-13T06:00:00Z");
    let stat = lines
        .iter()
        .filter_map(|l| l.get("stat"))
        .find(|s| s[0] == "hour" && s[2] == hour)
        .expect("the hour's row");
    assert_eq!(
        (stat[6].as_f64(), stat[8].as_u64()),
        (Some(0.0), Some(u64::from(flag::CORRECTED))),
        "{stat}"
    );
    let plain = lines
        .iter()
        .filter_map(|l| l.get("stat"))
        .find(|s| s[0] == "hour" && s[2] == hour - HOUR)
        .expect("the hour before");
    assert_eq!(
        plain.as_array().map(Vec::len),
        Some(8),
        "no flags, no ninth: {plain}"
    );
}

/// A flat's move-out takes its fixes away.
#[tokio::test]
async fn a_move_out_takes_the_fixes() {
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
    // A fix kept for the flat, as its own would be.
    let doc = Fix {
        id: "ef_flat1".into(),
        device: "d_flat_meter".into(),
        part: "main".into(),
        start: at("2026-10-13T06:00:00Z"),
        action: Action::Wrong,
        spread: None,
        hours: Vec::new(),
        by: None,
        at: at("2026-10-14T06:00:00Z"),
    };
    let f = fid.clone();
    c.db.call(move |dbs| write(&dbs.home, &f, &doc)).await.unwrap();
    let (st, op) = ask(c, &sr, "POST", "/move-out", Some(json!({}))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let op = op["id"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        if lock(&c.ops).get(&op).is_some_and(|o| o.is_final()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let f = fid.clone();
    let rows: i64 =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT count(*) FROM energy_fix WHERE home = ?1", [f], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(rows, 0, "the move-out takes the flat's fixes");
}

/// A kept figure reads back to the same bits, whatever it is.
#[test]
fn a_kept_row_reads_back_to_the_bit() {
    for x in [
        0.1 + 0.2,
        1.0 / 3.0,
        1e-300,
        123_456_789.123_456_78,
        -0.0,
        f64::MAX,
        5e-324,
    ] {
        assert_eq!(
            exact_of(&exact(Some(x))).flatten().map(f64::to_bits),
            Some(x.to_bits()),
            "{x}"
        );
    }
    let r = StatRow {
        value_id: 0,
        start: 7,
        mean: None,
        min: Some(0.1 + 0.2),
        max: None,
        sum: Some(2.0 / 3.0),
        last: Some(18_402.61),
        n: Some(3),
        flags: flag::SPREAD | flag::CORRECTED,
        high: None,
    };
    let back = row_of(&row_doc(&r), 7).unwrap();
    assert_eq!(format!("{back:?}"), format!("{r:?}"));
}

/// The statements take the hour's day as the stats' bucket and the flag's
/// bit as `corrected`.
#[test]
fn the_statements_name_the_bucket_and_the_bit() {
    for sql in [PUT_SQL, DROP_SQL, crate::history::WRITE_HOUR] {
        assert!(sql.contains(&format!("?2 / {HOUR_BUCKET}")), "{sql}");
    }
    assert!(crate::history::WRITE_HOUR.contains(&format!("& {} = 0", flag::CORRECTED)));
}

/// The input's rules alone.
#[test]
fn the_input_s_rules() {
    let ok = parse(
        &json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "spread",
                             "spread_from": "2026-12-02T01:00:00Z", "spread_to": "2026-12-09T01:00:00Z" }),
    )
    .unwrap();
    assert_eq!(ok.hours().len(), 168);
    for (body, field) in [
        (
            json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "zero", "x": 1 }),
            "/x",
        ),
        (
            json!({ "device": "m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "zero" }),
            "/device",
        ),
        (
            json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "half" }),
            "/action",
        ),
        (
            json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "zero",
                 "spread_from": "2026-12-02T01:00:00Z" }),
            "/spread_from",
        ),
        (
            json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "spread",
                 "spread_from": "2026-12-02T05:00:00Z", "spread_to": "2026-12-02T07:00:00Z" }),
            "/spread_from",
        ),
        (
            json!({ "device": "d_m", "part": "main", "start": "2026-12-02T04:00:00Z", "action": "spread",
                 "spread_from": "2026-12-02T04:00:00Z", "spread_to": "2026-12-02T05:00:00Z" }),
            "/spread_to",
        ),
    ] {
        let e = parse(&body).unwrap_err();
        assert_eq!(e.field.as_deref(), Some(field), "{body}");
    }
}
