//! Bringing in history through the API: a year of a supplier's CSV gives
//! last year's comparison, a second file still stops at HomeSM's own first
//! hour, `GET` reads the record, `DELETE` takes the hours out, a restart
//! keeps every seed, a helper on the meter counts the same hours, and who
//! may and for which part.

use axum::http::StatusCode;
use homesm_base::time::{HOUR, MINUTE, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};

use super::*;
use crate::api::tests::{As, call, call_raw, home, person, session};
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

fn reading(cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new("plug", "main", cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

/// A supplier's CSV of 100 Wh in each hour from `from` to `to` (an
/// Octopus-like export: start, end, consumption in kWh, UTC).
fn csv(from: i64, to: i64) -> Vec<u8> {
    let mut s = String::from("Start,End,Consumption (kWh)\n");
    let mut t = from;
    while t < to {
        s.push_str(&format!(
            "{},{},0.1\n",
            format_rfc3339(t),
            format_rfc3339(t + HOUR)
        ));
        t += HOUR;
    }
    s.into_bytes()
}

async fn ask(c: &Arc<Core>, s: &str, method: &str, path: &str) -> (StatusCode, Json) {
    let r = call(c, As::Cookie(s), None, method, path, None, &[]).await;
    (r.status, r.json)
}

async fn send(c: &Arc<Core>, s: &str, query: &str, body: Vec<u8>) -> (StatusCode, Json) {
    let r = call_raw(
        c,
        As::Cookie(s),
        None,
        "POST",
        &format!("/energy/import?{query}"),
        Some(("text/csv", body)),
        &[],
    )
    .await;
    (r.status, r.json)
}

fn close(v: &Json, x: f64) -> bool {
    v.as_f64().is_some_and(|y| (y - x).abs() < 1e-6)
}

/// HomeSM's own first hour of the plug: its first reading at 21:30 UTC on
/// 12 October 2026 opens the hour from 21:00, so files may give hours up
/// to the local midnight before it (London, UTC+1): 22:00 UTC on the 11th.
const OWN: &str = "2026-10-12T22:00:00Z";
const UNTIL: &str = "2026-10-11T23:00:00Z";

/// A home whose plug counted 100 Wh an hour for 24 hours from 22:00 UTC on
/// 12 October 2026, at 0.25 a kWh; Amy administers it.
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
    let first = at("2026-10-12T23:00:00Z");
    c.module_readings(
        MODULE,
        (0..=24)
            .map(|i| {
                reading(
                    "energy_meter",
                    "imported",
                    1000.0 + 100.0 * i as f64,
                    first + i * HOUR - 30 * MINUTE,
                )
            })
            .collect(),
    );
    c.flush(true).await;
    let tariffs = json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
        { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 } }
    ] } } });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        "/energy/tariffs",
        Some(tariffs),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    (s, plug)
}

/// A year of a supplier's CSV, sent in two files, gives last year's
/// comparison: the preview writes nothing, the second file still stops at
/// HomeSM's own first hour (its hours on that day are out of range), the
/// same file again writes nothing more, and `GET` reads the record.
#[tokio::test]
async fn a_year_brought_in_gives_last_year_s_comparison() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let target = format!("device={plug}&part=main");
    let (until, september, year_ago) = (at(UNTIL), at("2026-09-01T01:00:00Z"), at("2025-10-11T23:00:00Z"));
    // The preview.
    let (st, v) = send(c, &s, &target, csv(september, until)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let recent = (until - september) / HOUR;
    assert_eq!(
        (v["hours"].as_i64(), v.get("written")),
        (Some(recent), None),
        "{v}"
    );
    let (_, none) = ask(c, &s, "GET", &format!("/energy/import?{target}")).await;
    assert_eq!(none, json!({ "hours": 0 }));
    // Written.
    let (st, v) = send(c, &s, &format!("{target}&preview=false"), csv(september, until)).await;
    assert_eq!((st, v["written"].as_i64()), (StatusCode::OK, Some(recent)), "{v}");
    // The year before it, and HomeSM's own first day: only the year.
    let own_day = at("2026-10-12T23:00:00Z");
    let mut both = csv(year_ago, september);
    both.extend_from_slice(&csv(until, own_day)[28..]);
    let (st, v) = send(c, &s, &format!("{target}&preview=false"), both).await;
    let older = (september - year_ago) / HOUR;
    assert_eq!((st, v["written"].as_i64()), (StatusCode::OK, Some(older)), "{v}");
    assert_eq!(v["skipped"]["out_of_range"].as_i64(), Some(24), "{v}");
    let (_, rec) = ask(c, &s, "GET", &format!("/energy/import?{target}")).await;
    assert_eq!(
        rec,
        json!({ "hours": older + recent, "first": format_rfc3339(year_ago), "last": format_rfc3339(until - HOUR) })
    );
    // Again: nothing more.
    let (_, v) = send(c, &s, &format!("{target}&preview=false"), csv(september, until)).await;
    assert_eq!(v["written"].as_i64(), Some(0), "{v}");
    // 13 October 2026 against 13 October 2025.
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "GET",
        "/energy?from=2026-10-12T23:00:00Z&to=2026-10-13T23:00:00Z&compare=last_year",
        None,
        &[],
    )
    .await;
    let a = r.json;
    assert!(
        close(&a["measured_wh"], 2400.0) && close(&a["compare"]["measured_wh"], 2400.0),
        "{a}"
    );
    assert!(close(&a["compare"]["cost"], 0.6), "{a}");
    assert_eq!(a["compare"]["flags"], json!({ "brought_in": 24 }), "{a}");
    // HomeSM's own first hour is kept apart.
    let v = lock(&c.model).value_ids[&key(&plug, "main")];
    let own =
        c.db.call(move |dbs| record(&dbs.stats, v))
            .await
            .unwrap()
            .unwrap()
            .own_first;
    assert_eq!(own, at(OWN));
}

/// `DELETE` takes every brought-in hour out and the record with them; the
/// hours HomeSM counted stay, and the days are made again.
#[tokio::test]
async fn taken_out_again() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let target = format!("device={plug}&part=main");
    let from = at("2026-10-01T23:00:00Z");
    let (_, v) = send(c, &s, &format!("{target}&preview=false"), csv(from, at(UNTIL))).await;
    let n = v["written"].as_i64().unwrap();
    assert!(n > 0, "{v}");
    // The days made since (the tariffs and the import marked them).
    c.db.call(|dbs| {
        dbs.stats
            .execute("DELETE FROM energy_redo", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let (st, v) = ask(c, &s, "DELETE", &format!("/energy/import?{target}")).await;
    assert_eq!((st, v), (StatusCode::OK, json!({ "removed": n })));
    let (_, rec) = ask(c, &s, "GET", &format!("/energy/import?{target}")).await;
    assert_eq!(rec, json!({ "hours": 0 }));
    let (_, a) = ask(
        c,
        &s,
        "GET",
        "/energy?from=2026-10-01T23:00:00Z&to=2026-10-13T23:00:00Z",
    )
    .await;
    assert!(close(&a["measured_wh"], 2400.0), "only HomeSM's own: {a}");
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
    assert_eq!(marked, Some(tz.local_day(from)), "its days to be made again");
    let (st, v) = ask(c, &s, "DELETE", &format!("/energy/import?{target}")).await;
    assert_eq!((st, v), (StatusCode::OK, json!({ "removed": 0 })));
}

/// A restart after an import goes on from the same seeds: the newest row
/// and its run are not moved by hours written before every other.
#[tokio::test]
async fn a_restart_after_an_import_keeps_the_seeds() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
    let v = lock(&c.model).value_ids[&key(&plug, "main")];
    let seeds = |c: Arc<Core>| async move {
        let s =
            c.db.call(move |dbs| history::read_seeds(dbs, &[v]))
                .await
                .unwrap();
        format!("{:?} {:?}", s.rows, s.runs)
    };
    let before = seeds(c.clone()).await;
    let (_, w) = send(
        c,
        &s,
        &format!("device={plug}&part=main&preview=false"),
        csv(at("2026-10-01T23:00:00Z"), at(UNTIL)),
    )
    .await;
    assert!(w["written"].as_i64().is_some_and(|n| n > 0), "{w}");
    assert_eq!(seeds(c.clone()).await, before);
    let c2 = Core::open(c.cfg.clone()).await.unwrap();
    assert_eq!(seeds(c2.clone()).await, before, "after a restart");
    let first: Option<i64> = c2
        .db
        .call(move |dbs| {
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
        Some(at("2026-10-01T23:00:00Z")),
        "the oldest row can be there"
    );
}

/// A helper counting the plug's power counts the hours before the plug's
/// meter gives its first number; history brought into the meter before
/// that day leaves the helper's hours as they were.
#[tokio::test]
async fn a_helper_counts_the_same_hours_after_an_import() {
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
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    let r = call(
        c,
        As::Cookie(&s),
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
    {
        let k = (
            helper.clone(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            "imported".to_owned(),
        );
        let mut m = lock(&c.model);
        let x = m.values.get_mut(&k).unwrap();
        (x.at, x.since) = (t0 - 10 * MINUTE, t0 - 10 * MINUTE);
        let vid = m.value_ids[&k];
        drop(m);
        lock(&c.history).drop_running(vid);
    }
    let null = |t: i64| {
        Reading::new("plug", "main", "energy_meter", "imported", Data::Null)
            .at(t)
            .quality(Quality::Unknown)
    };
    for t in [t0, t0 + 10 * MINUTE] {
        c.module_readings(
            MODULE,
            vec![reading("power_measurement", "power", 1000.0, t), null(t)],
        );
    }
    c.module_readings(
        MODULE,
        vec![
            reading("power_measurement", "power", 1000.0, t0 + 2 * HOUR),
            reading("energy_meter", "imported", 500.0, t0 + 2 * HOUR + 5 * MINUTE),
        ],
    );
    c.module_readings(
        MODULE,
        vec![
            reading("power_measurement", "power", 1000.0, t0 + 2 * HOUR + 10 * MINUTE),
            reading("energy_meter", "imported", 600.0, t0 + 2 * HOUR + 35 * MINUTE),
        ],
    );
    c.flush(true).await;
    let span = format!(
        "/energy?from={}&to={}",
        format_rfc3339(t0),
        format_rfc3339(t0 + 3 * HOUR)
    );
    let parts = |a: &Json| -> Vec<(String, f64)> {
        a["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["device"].as_str().unwrap().to_owned(),
                    p["wh"].as_f64().unwrap(),
                )
            })
            .collect()
    };
    let (_, before) = ask(c, &s, "GET", &span).await;
    assert_eq!(
        parts(&before),
        vec![(helper.clone(), 166.7), (plug.clone(), 100.0)],
        "{before}"
    );
    // The plug's history up to the local midnight before its first hour.
    let (_, w) = send(
        c,
        &s,
        &format!("device={plug}&part=main&preview=false"),
        csv(at("2026-10-10T23:00:00Z"), at("2026-10-12T23:00:00Z")),
    )
    .await;
    assert_eq!(w["written"].as_i64(), Some(48), "{w}");
    let (_, after) = ask(c, &s, "GET", &span).await;
    assert_eq!(
        parts(&after),
        parts(&before),
        "the helper's hours stay its own: {after}"
    );
}

/// An energy-from-power helper that counted the plug's days before its meter
/// first reported: history brought into the meter stops before the
/// helper's first day, so no hour counts twice; the meter's own first hour
/// stays where it was, and the helper keeps its days.
#[tokio::test]
async fn history_stops_before_the_days_a_helper_on_the_part_counted() {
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
    let plug = lock(&c.model).device_id_for(MODULE, "plug").cloned().unwrap();
    let r = call(
        c,
        As::Cookie(&s),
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
    let value = |d: &str| {
        let k = (
            d.to_owned(),
            "main".to_owned(),
            "energy_meter".to_owned(),
            "imported".to_owned(),
        );
        lock(&c.model).value_id(&k).0
    };
    let (hv, pv) = (value(&helper), value(&plug));
    // Local midnights in London: the helper counts the 11th and the
    // 12th of October, the meter from the 13th.
    let (d0, d1, d3) = (
        at("2026-10-09T23:00:00Z"),
        at("2026-10-10T23:00:00Z"),
        at("2026-10-12T23:00:00Z"),
    );
    c.db.call(move |dbs| {
        let e = |e: rusqlite::Error| e.to_string();
        let mut t = d1;
        while t < d3 + 2 * HOUR {
            let v = if t < d3 { hv } else { pv };
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, sum, last, n) VALUES (?2 / 86400000, ?1, ?2, 50, 50, 12)",
                    params![v, t],
                )
                .map_err(e)?;
            t += HOUR;
        }
        Ok(())
    })
    .await
    .unwrap();
    let (st, w) = send(
        c,
        &s,
        &format!("device={plug}&part=main&preview=false"),
        csv(d0, d3),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{w}");
    assert_eq!(w["written"].as_i64(), Some(24), "the 10th alone: {w}");
    let (_, a) = ask(
        c,
        &s,
        "GET",
        &format!("/energy?from={}&to={}", format_rfc3339(d1), format_rfc3339(d3)),
    )
    .await;
    assert!(
        close(&a["measured_wh"], 48.0 * 50.0),
        "the helper's days alone: {a}"
    );
    let own =
        c.db.call(move |dbs| record(&dbs.stats, pv))
            .await
            .unwrap()
            .map(|r| r.own_first);
    assert_eq!(own, Some(d3), "the meter's own first hour, not the helper's");
}

/// Configure for the home and the device; any part with a meter, none
/// without; a body of CSV or JSON only.
#[tokio::test]
async fn who_and_which_part() {
    let h = home().await;
    let (s, plug) = plug_home(&h).await;
    let c = &h.core;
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
    let body = csv(at("2026-10-10T23:00:00Z"), at(UNTIL));
    let target = format!("device={plug}&part=main");
    let (st, _) = send(c, &sb, &target, body.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = ask(c, &sb, "GET", &format!("/energy/import?{target}")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    c.module_devices(MODULE, vec![device("lamp", "light", &["onoff"])], false);
    let lamp = lock(&c.model).device_id_for(MODULE, "lamp").cloned().unwrap();
    let (st, e) = send(c, &s, &format!("device={lamp}&part=main"), body.clone()).await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/part")),
        "{e}"
    );
    let (st, _) = send(c, &s, &format!("device={plug}&part=other"), body.clone()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let r = call_raw(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/energy/import?{target}"),
        Some(("text/plain", body)),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // The plug is no grid meter, and takes history.
    let (st, v) = send(c, &s, &target, csv(at("2026-10-10T23:00:00Z"), at(UNTIL))).await;
    assert_eq!((st, v["hours"].as_i64()), (StatusCode::OK, Some(24)), "{v}");
}

/// A `stats.db` of format 2 made before the import's record gets its table
/// at start, its rows untouched.
#[tokio::test]
async fn a_stats_db_without_the_record_s_table_gets_it() {
    let dir = std::env::temp_dir().join(format!("homesm-brought-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    {
        let c = rusqlite::Connection::open(dir.join("stats.db")).unwrap();
        let without = crate::db::STATS_TABLES
            .split(';')
            .filter(|s| !s.contains("energy_import"))
            .collect::<Vec<_>>()
            .join(";");
        c.execute_batch(&without).unwrap();
        c.execute_batch(
            "INSERT INTO meta (key, value) VALUES ('format', '2');
             INSERT INTO stat_hour (d, value_id, start, sum) VALUES (0, 1, 0, 5);",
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
    let (table, rows): (i64, i64) = core
        .db
        .call(|dbs| {
            let n = |sql: &str| {
                dbs.stats
                    .query_row(sql, [], |r| r.get(0))
                    .map_err(|e| e.to_string())
            };
            Ok((
                n("SELECT count(*) FROM sqlite_master WHERE name = 'energy_import'")?,
                n("SELECT count(*) FROM stat_hour")?,
            ))
        })
        .await
        .unwrap();
    assert_eq!((table, rows), (1, 1));
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}
