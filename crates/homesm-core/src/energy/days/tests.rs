//! The day rollup through the program as it runs: a year from documents
//! against the same year from hourly rows, field by field; a change that
//! makes days again and the hourly rows meanwhile; a month per call; who
//! sees what; a profile after its 5-minute rows are gone; a day open while
//! an hour of it waits; the time zone and a tariff; a move-out and a
//! package; the format step of `stats.db`; and the memory of a year.

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::Principal;
use crate::api::tests::{As, call, home, person, session};
use crate::energy::tariffs;
use crate::model::{Estimate, FIRST_HOME, PartOverride, Right, Rights};

const MODULE: &str = "zigbee";

/// The moment the tests of the rollup ask at, never the clock's, so that
/// none rests on today's date or the time of day: the 20th of a
/// month in the afternoon, the clocks changed twice since the year began,
/// more than 10 days into the year and the month.
const NOW: &str = "2026-11-20T14:30:00Z";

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

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

fn value_of(c: &Core, device: &str, cap: &str, value: &str) -> i64 {
    let key = (
        device.to_owned(),
        "main".to_owned(),
        cap.to_owned(),
        value.to_owned(),
    );
    lock(&c.model).value_id(&key).0
}

/// Sets a part's override in the model.
fn set_part(c: &Core, device: &str, o: PartOverride) {
    if let Some(d) = lock(&c.model).devices.get_mut(device) {
        d.parts.insert("main".into(), o);
    }
}

/// Writes hourly rows `(value, start, sum, mean, flags)`, each in its day.
async fn hours(c: &Arc<Core>, rows: Vec<(i64, i64, f64, Option<f64>, u32)>) {
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut st = tx
                .prepare(&format!(
                    "INSERT OR REPLACE INTO stat_hour (d, value_id, start, mean, sum, last, n, flags)
                     VALUES (?2 / {}, ?1, ?2, ?4, ?3, ?3, 12, ?5)",
                    crate::db::HOUR_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            for (v, start, sum, mean, flags) in rows {
                st.execute(params![v, start, sum, mean, flags])
                    .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// Writes 5-minute rows `(value, start, sum)`.
async fn fives_in(c: &Arc<Core>, rows: Vec<(i64, i64, f64)>) {
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut st = tx
                .prepare(&format!(
                    "INSERT OR REPLACE INTO stat_5min (q, value_id, start, sum, last, n)
                     VALUES (?2 / {}, ?1, ?2, ?3, ?3, 1)",
                    crate::db::FIVE_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            for (v, start, sum) in rows {
                st.execute(params![v, start, sum]).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// How many documents a home has, and its mark.
async fn stored(c: &Arc<Core>, home: &str) -> (i64, Option<i64>) {
    let h = home.to_owned();
    c.db.call(move |dbs| {
        let n = dbs
            .stats
            .query_row("SELECT count(*) FROM energy_day WHERE home = ?1", [&h], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        Ok((n, mark_of(&dbs.stats, &h)?))
    })
    .await
    .unwrap()
}

fn asker(c: &Core, person: &str) -> Principal {
    crate::pictures::asker(&lock(&c.model), FIRST_HOME, person).unwrap()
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

/// Every number of two answers within 0.1 Wh and 0.0001 of a currency
/// (a share within 0.1), every other field the same; where they differ is
/// named.
fn same(a: &Json, b: &Json, at: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            let tol = if at.ends_with("wh") || at.ends_with("share") {
                0.1
            } else {
                1e-4
            };
            if (x - y).abs() > tol + 1e-9 {
                out.push(format!("{at}: {x} and {y}"));
            }
        }
        (Json::Object(x), Json::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let none = Json::Null;
                same(
                    x.get(k).unwrap_or(&none),
                    y.get(k).unwrap_or(&none),
                    &format!("{at}/{k}"),
                    out,
                );
            }
        }
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{at}/{i}"), out);
            }
        }
        _ if a == b => {}
        _ => out.push(format!("{at}: {a} and {b}")),
    }
}

fn assert_same(a: &Json, b: &Json) {
    let mut out = Vec::new();
    same(a, b, "", &mut out);
    assert!(out.is_empty(), "{}", out.join("\n"));
}

/// A home in London over the year before `now`: a whole-home meter, a
/// fridge and a kettle with meters (the fridge's hours flagged now and
/// then, the meter's at each restart), a lamp with an estimate by its
/// brightness, a price of 0.25 a kWh with 0.5 a day, and from `change`
/// 0.30 with 12 a month. Answers the devices' ids: mains, fridge, kettle,
/// lamp.
async fn year_home(c: &Arc<Core>, now: i64, change: i64) -> [String; 4] {
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["energy_meter"]),
            device("fridge", "plug", &["energy_meter"]),
            device("kettle", "plug", &["energy_meter"]),
            device("lamp", "light", &["onoff", "level"]),
        ],
        true,
    );
    let ids = ["mains", "fridge", "kettle", "lamp"].map(|d| id_of(c, d));
    set_part(
        c,
        &ids[0],
        PartOverride {
            energy: Some(crate::energy::roles::PartEnergy {
                role: Some(crate::energy::roles::Role::Grid),
                ..Default::default()
            }),
            ..PartOverride::default()
        },
    );
    set_part(
        c,
        &ids[3],
        PartOverride {
            estimate: Some(Estimate {
                watts: 10.0,
                off_watts: Some(0.5),
                constant: false,
            }),
            ..PartOverride::default()
        },
    );
    {
        let mut m = lock(&c.model);
        m.meta.tz = TimeZone::named("Europe/London").unwrap();
        m.meta.time_zone = "Europe/London".into();
        for id in &ids {
            if let Some(d) = m.devices.get_mut(id) {
                d.added = now - 400 * DAY;
            }
        }
    }
    let tz = TimeZone::named("Europe/London").unwrap();
    let day = |d: i64| {
        let (y, m, dd) = homesm_base::time::civil_from_days(d);
        format!("{y:04}-{m:02}-{dd:02}")
    };
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 },
              "standing_charge": { "amount": 0.5, "per": "day" } },
            { "valid_from": day(tz.local_day(change)), "price": { "kind": "fixed", "per_unit": 0.3 },
              "standing_charge": { "amount": 12.0, "per": "month" } },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let v = [
        value_of(c, &ids[0], "energy_meter", "imported"),
        value_of(c, &ids[1], "energy_meter", "imported"),
        value_of(c, &ids[2], "energy_meter", "imported"),
        value_of(c, &ids[3], "onoff", "on"),
    ];
    let first = periods::midnight(&tz, tz.local_day(now) - 370);
    let end = now - now.rem_euclid(HOUR);
    let mut rows = Vec::new();
    let mut h = first;
    let mut k = 0i64;
    while h < end {
        let local = tz.civil(h).hour;
        let fridge = 60.0 + (k % 7) as f64;
        let kettle = if k % 5 == 0 { 220.0 } else { 0.0 };
        rows.push((
            v[0],
            h,
            300.0 + fridge + kettle + (k % 11) as f64,
            None,
            if k % 97 == 0 { history::flag::RESTARTED } else { 0 },
        ));
        rows.push((
            v[1],
            h,
            fridge,
            None,
            if k % 31 == 0 { history::flag::NOISE } else { 0 },
        ));
        if kettle > 0.0 {
            rows.push((v[2], h, kettle, None, 0));
        }
        if (18..23).contains(&local) {
            rows.push((v[3], h, 0.75, Some(40.0 + (k % 5) as f64 * 10.0), 0));
        }
        h += HOUR;
        k += 1;
    }
    hours(c, rows).await;
    ids.map(|s| s.to_owned())
}

/// A year from the documents equals the same year from the hourly rows,
/// field by field, by day and by month: with a tariff change, an estimate
/// with a power when off, a whole-home meter, flags, the clocks changing
/// twice, and the year before compared. The documents are read: an hour
/// deleted from a closed day after its document was made is still counted.
#[tokio::test]
async fn a_year_from_documents_equals_a_year_from_hourly_rows() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let now = at(NOW);
    let ids = year_home(c, now, now - 150 * DAY).await;
    let amy = asker(c, &pa);
    let queries = [
        "period=year",
        "period=year&group=month",
        "period=month&compare=previous",
        "period=year&compare=last_year",
        "period=week",
    ];
    let mut by_hours = Vec::new();
    for q in queries {
        by_hours.push(figures_of(c, &amy, q, now).await);
    }
    assert_eq!(stored(c, FIRST_HOME).await.0, 0, "no document yet");
    let calls = roll_at(c, now).await;
    let (n, mark) = stored(c, FIRST_HOME).await;
    assert!(n >= 365, "{n} documents");
    assert_eq!(mark, None);
    assert!(calls >= 13, "{calls} calls");
    for (q, a) in queries.iter().zip(&by_hours) {
        let b = figures_of(c, &amy, q, now).await;
        assert!(a["parts"].as_array().is_some_and(|p| p.len() == 3), "{q}: {a}");
        assert!(a.get("grid").is_some() && a.get("flags").is_some(), "{q}: {a}");
        assert_same(a, &b);
    }
    // An hour of a closed day gone from the hourly rows: the documents
    // still count it, the hourly rows of the running day as before.
    let tz = TimeZone::named("Europe/London").unwrap();
    let gone = periods::midnight(&tz, tz.local_day(now) - 20) + 10 * HOUR;
    let fridge = value_of(c, &ids[1], "energy_meter", "imported");
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "DELETE FROM stat_hour WHERE d = ?1 AND value_id = ?2 AND start = ?3",
                params![gone / crate::db::HOUR_BUCKET, fridge, gone],
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let b = figures_of(c, &amy, "period=year", now).await;
    assert_same(&by_hours[0], &b);
}

/// The clock ran three days ahead, and the days it came past have their
/// documents; once it is put right, each is made again when it ends.
#[tokio::test]
async fn days_a_clock_ahead_came_past_are_made_again() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let ahead = at(NOW);
    let now = ahead - 3 * DAY;
    let ids = year_home(c, ahead, ahead - 150 * DAY).await;
    let amy = asker(c, &pa);
    roll_at(c, ahead).await;
    let of_clock_ahead = figures_of(c, &amy, "period=week", ahead).await;
    let fridge = value_of(c, &ids[1], "energy_meter", "imported");
    let seeds =
        c.db.call(move |dbs| crate::history::ahead::take_back(dbs, &[fridge], now))
            .await
            .unwrap();
    lock(&c.history).put_right(seeds, now, 3 * DAY);
    roll_at(c, now).await;
    // The three days as they really were.
    let first = now - now.rem_euclid(HOUR) + HOUR;
    let real = (0..).map(|n| first + n * HOUR).take_while(|t| *t < ahead);
    hours(c, real.map(|t| (fridge, t, 500.0, None, 0)).collect()).await;
    roll_at(c, ahead).await;
    let from_documents = figures_of(c, &amy, "period=week", ahead).await;
    c.db.call(|dbs| {
        dbs.stats
            .execute_batch("DELETE FROM energy_day; DELETE FROM energy_sum; DELETE FROM energy_month;")
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    assert_same(&figures_of(c, &amy, "period=week", ahead).await, &from_documents);
    assert_ne!(of_clock_ahead["parts"], from_documents["parts"]);
}

/// An estimate changed makes every day again; until the rollup has made
/// them, the days are worked out from the hourly rows with the new
/// estimate, never from the old documents.
#[tokio::test]
async fn a_changed_estimate_redoes_past_days_from_hourly_rows_meanwhile() {
    let h = home().await;
    let c = &h.core;
    let p = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &p);
    let now = at(NOW);
    let ids = year_home(c, now, now - 150 * DAY).await;
    let amy = asker(c, &p);
    roll_at(c, now).await;
    // The month to the 20th, nearly 20 days of the lamp.
    let q = "period=month";
    let before = figures_of(c, &amy, q, now).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{}", ids[3]),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 20, "off_watts": 0.5 } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(stored(c, FIRST_HOME).await.1, Some(i64::MIN), "every day marked");
    let meanwhile = figures_of(c, &amy, q, now).await;
    let lamp = |v: &Json| {
        v["parts"]
            .as_array()
            .and_then(|l| l.iter().find(|x| x["device"] == ids[3].as_str()).cloned())
            .and_then(|p| p["wh"].as_f64())
            .unwrap_or_default()
    };
    // The lamp's time on at 20 W, not the documents' 10 W.
    assert!(lamp(&meanwhile) > lamp(&before) + 100.0, "{before}\n{meanwhile}");
    // The same as the rollup gives once it has made the days again.
    roll_at(c, now).await;
    assert_eq!(stored(c, FIRST_HOME).await.1, None);
    let after = figures_of(c, &amy, q, now).await;
    assert_same(&meanwhile, &after);
}

/// A redo of 400 days takes 14 calls of the rollup, a calendar month a
/// call, each a database call of its own; the mark moves on after each.
#[tokio::test]
async fn a_redo_of_400_days_takes_fourteen_calls_a_month_each() {
    let h = home().await;
    let c = &h.core;
    let tz = TimeZone::named("Europe/London").unwrap();
    // The 400 days to the 27th of November 2026 begin on the 24th of
    // October 2025: 14 calendar months.
    let now = at("2026-11-28T13:00:00Z");
    c.module_devices(MODULE, vec![device("fridge", "plug", &["energy_meter"])], true);
    {
        let mut m = lock(&c.model);
        m.meta.tz = tz.clone();
        m.meta.time_zone = "Europe/London".into();
    }
    let v = value_of(c, &id_of(c, "fridge"), "energy_meter", "imported");
    let last = tz.local_day(now) - 1;
    let first = last - 399;
    let mut rows = Vec::new();
    let mut t = periods::midnight(&tz, first);
    while t < periods::midnight(&tz, last + 1) {
        rows.push((v, t, 50.0, None, 0));
        t += HOUR;
    }
    hours(c, rows).await;
    assert_eq!(roll_at(c, now).await, 14, "the first documents, a month a call");
    assert_eq!(stored(c, FIRST_HOME).await, (400, None));
    let h2 = FIRST_HOME.to_owned();
    c.db.call(move |dbs| redo_from(dbs, &h2, first)).await.unwrap();
    // Call by call: the mark moves a month on each time.
    let mut calls = 0;
    let mut marks = Vec::new();
    loop {
        let c2 = c.clone();
        calls += 1;
        let more =
            c.db.call(move |dbs| step(&c2, dbs, FIRST_HOME, now))
                .await
                .unwrap();
        marks.push(stored(c, FIRST_HOME).await.1);
        if !more {
            break;
        }
    }
    assert_eq!(calls, 14, "{marks:?}");
    assert_eq!(
        marks[0],
        Some(tz.local_day(at("2025-11-01T13:00:00Z"))),
        "{marks:?}"
    );
    assert_eq!(marks[13], None, "{marks:?}");
}

/// Who sees what: someone who may not see the kettle gets the totals
/// without it; one who may see the whole-home meter gets the home's
/// figures with the kettle inside the rest, unnamed; the same from the
/// documents as from the hourly rows.
#[tokio::test]
async fn a_person_gets_the_parts_they_may_see_from_documents_too() {
    let h = home().await;
    let c = &h.core;
    let now = at(NOW);
    let ids = year_home(c, now, now - 150 * DAY).await;
    // Bo may see the whole-home meter, the fridge and the lamp, not the
    // kettle; Cy the fridge and the lamp alone.
    let mut rights = Rights::default();
    for k in [1, 3] {
        rights.devices.insert(ids[k].clone(), Right::See);
    }
    let pc = person(c, "cy", rights.clone()).await;
    rights.devices.insert(ids[0].clone(), Right::See);
    let pb = person(c, "bo", rights).await;
    let (bo, cy) = (asker(c, &pb), asker(c, &pc));
    let bo_hours = figures_of(c, &bo, "period=year", now).await;
    let cy_hours = figures_of(c, &cy, "period=year", now).await;
    roll_at(c, now).await;
    let bo_docs = figures_of(c, &bo, "period=year", now).await;
    let cy_docs = figures_of(c, &cy, "period=year", now).await;
    assert_same(&bo_hours, &bo_docs);
    assert_same(&cy_hours, &cy_docs);
    let names = |v: &Json| -> Vec<String> {
        v["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["device"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert!(!names(&bo_docs).contains(&ids[2]), "{bo_docs}");
    assert!(
        bo_docs.get("grid").is_some() && bo_docs.get("rest").is_some(),
        "{bo_docs}"
    );
    // The kettle is inside the rest: the home's energy less the fridge's
    // and the lamp's.
    let wh = |v: &Json, k: &str| v[k]["wh"].as_f64().unwrap_or(0.0);
    let parts: f64 = bo_docs["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["wh"].as_f64().unwrap())
        .sum();
    assert!(
        (wh(&bo_docs, "home") - parts - wh(&bo_docs, "rest")).abs() < 0.2,
        "{bo_docs}"
    );
    assert!(cy_docs.get("grid").is_none(), "{cy_docs}");
    assert!(
        !names(&cy_docs).contains(&ids[2]) && !names(&cy_docs).contains(&ids[0]),
        "{cy_docs}"
    );
}

/// A day's profile is stored when the day closes and shown after its
/// 5-minute rows are gone; a redo of the day keeps it, and keeps the
/// energy drawn by quarter hour and the lowest 5-minute power.
#[tokio::test]
async fn a_days_profile_outlives_its_five_minute_rows_and_a_redo() {
    let h = home().await;
    let c = &h.core;
    let p = person(c, "amy", Rights::administrator()).await;
    let amy = asker(c, &p);
    let now = at(NOW);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    set_part(
        c,
        &mains,
        PartOverride {
            energy: Some(crate::energy::roles::PartEnergy {
                role: Some(crate::energy::roles::Role::Grid),
                ..Default::default()
            }),
            ..PartOverride::default()
        },
    );
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let v = value_of(c, &mains, "energy_meter", "imported");
    // A day 12 days ago, older than 5-minute rows are kept: its rows as
    // they were when it closed.
    let day = tz.local_day(now) - 12;
    let (start, end) = (periods::midnight(&tz, day), periods::midnight(&tz, day + 1));
    let (mut hourly, mut five) = (Vec::new(), Vec::new());
    let mut t = start;
    while t < end {
        let wh = if (t / (5 * MINUTE)) % 12 == 3 { 60.0 } else { 10.0 };
        five.push((v, t, wh));
        t += 5 * MINUTE;
    }
    let mut t = start;
    while t < end {
        let sum: f64 = five
            .iter()
            .filter(|r| r.1 >= t && r.1 < t + HOUR)
            .map(|r| r.2)
            .sum();
        hourly.push((v, t, sum, None, 0));
        t += HOUR;
    }
    hours(c, hourly).await;
    fives_in(c, five).await;
    roll_at(c, now).await;
    let named = super::super::profile::day_text(day);
    let shown = super::super::profile::answer(c, &amy, Some(&named), now)
        .await
        .map_err(|e| e.message)
        .unwrap();
    let home_w = shown["streams"]["home"].as_array().unwrap().clone();
    assert_eq!(home_w.len(), shown["slots"].as_u64().unwrap() as usize);
    assert!(home_w.iter().any(|x| x.as_f64() == Some(720.0)), "{shown}");
    assert!(home_w.iter().all(|x| x.as_f64().is_some()), "{shown}");
    let doc = {
        let h2 = FIRST_HOME.to_owned();
        c.db.call(move |dbs| doc_of(&dbs.stats, &h2, day))
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(doc.lowest_5min_w, Some(120.0));
    let profile_bytes: i64 =
        c.db.call(|dbs| {
            dbs.stats
                .query_row("SELECT length(doc) FROM energy_profile", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    println!("a day's profile of a whole-home meter, two streams of 288 slots: {profile_bytes} B");
    assert_eq!(doc.peak_quarter.map(|q| q.1), Some(80.0));
    // The 5-minute rows go; the profile stays, and so does it after a redo.
    c.db.call(move |dbs| {
        dbs.stats
            .execute("DELETE FROM stat_5min WHERE value_id = ?1", [v])
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let h2 = FIRST_HOME.to_owned();
    c.db.call(move |dbs| redo_from(dbs, &h2, day)).await.unwrap();
    roll_at(c, now).await;
    let again = super::super::profile::answer(c, &amy, Some(&named), now)
        .await
        .map_err(|e| e.message)
        .unwrap();
    assert_eq!(again, shown);
    let after = {
        let h2 = FIRST_HOME.to_owned();
        c.db.call(move |dbs| doc_of(&dbs.stats, &h2, day))
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(after.drawn_quarters, doc.drawn_quarters);
    assert_eq!(after.lowest_5min_w, doc.lowest_5min_w);
}

/// A day closes only once its last hour is written: while an hour of it
/// waits in the history (a reading of the plug before midnight, not yet
/// written), the day has no document; after the batch, it has one.
#[tokio::test]
async fn a_day_closes_only_once_its_last_hour_is_written() {
    let h = home().await;
    let c = &h.core;
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    c.module_devices(MODULE, vec![device("plug", "plug", &["energy_meter"])], true);
    let plug = id_of(c, "plug");
    let v = value_of(c, &plug, "energy_meter", "imported");
    let today = tz.local_day(at(NOW));
    // Rows of the days before, then readings of yesterday's last hour,
    // which wait in the history.
    let first = periods::midnight(&tz, today - 3);
    let midnight = periods::midnight(&tz, today);
    let mut rows = Vec::new();
    let mut t = first;
    while t < midnight - HOUR {
        rows.push((v, t, 20.0, None, 0));
        t += HOUR;
    }
    hours(c, rows).await;
    let reading = |wh: f64, at: i64| {
        Reading::new("plug", "main", "energy_meter", "imported", Data::Number(wh))
            .at(at)
            .quality(Quality::Fresh)
    };
    c.module_readings(MODULE, vec![reading(1000.0, midnight - 50 * MINUTE)]);
    c.module_readings(MODULE, vec![reading(1020.0, midnight - 10 * MINUTE)]);
    c.module_readings(MODULE, vec![reading(1030.0, midnight + 5 * MINUTE)]);
    // Yesterday's last hour ended and waits for the batch.
    let soon = midnight + 6 * MINUTE;
    roll_at(c, soon).await;
    let yesterday = today - 1;
    let has = |c: &Arc<Core>, day: i64| {
        let (c, h2) = (c.clone(), FIRST_HOME.to_owned());
        async move {
            c.db.call(move |dbs| doc_of(&dbs.stats, &h2, day))
                .await
                .unwrap()
                .is_some()
        }
    };
    assert!(has(c, yesterday - 1).await, "the day before is closed");
    assert!(!has(c, yesterday).await, "yesterday waits for its last hour");
    c.flush(false).await;
    roll_at(c, soon).await;
    assert!(has(c, yesterday).await, "closed once its last hour is written");
}

/// A time zone change drops every document of the home and makes every
/// day again; a tariff change makes the days from its date again only.
#[tokio::test]
async fn a_time_zone_change_redoes_every_day_a_tariff_change_from_its_date() {
    let h = home().await;
    let c = &h.core;
    let p = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &p);
    let now = at(NOW);
    year_home(c, now, now - 150 * DAY).await;
    roll_at(c, now).await;
    let (n, _) = stored(c, FIRST_HOME).await;
    assert!(n >= 365);
    // A tariff from 40 days ago on.
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let from = tz.local_day(now) - 40;
    let t = tariffs::answer(&lock(&c.model), FIRST_HOME);
    let mut list = t["media"]["electricity"]["tariffs"].as_array().cloned().unwrap();
    list.push(json!({ "valid_from": super::super::profile::day_text(from), "price": { "kind": "fixed", "per_unit": 0.4 } }));
    let body = json!({ "currency": "EUR", "media": { "electricity": { "tariffs": list } } });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(body),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(stored(c, FIRST_HOME).await, (n, Some(from)), "from its date only");
    roll_at(c, now).await;
    // The time zone: every document dropped, every day made again.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "time_zone": "America/New_York" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(stored(c, FIRST_HOME).await, (0, Some(i64::MIN)));
    roll_at(c, now).await;
    let (again, mark) = stored(c, FIRST_HOME).await;
    assert!(again >= 365 && mark.is_none(), "{again}");
}

/// A flat's move-out deletes its documents, profiles and mark with its
/// statistics; a package brought in marks every day of its home to be
/// made, which the rollup then makes from the rows it brought.
#[tokio::test]
async fn move_out_deletes_the_documents_and_a_package_marks_them_to_be_made() {
    let h = home().await;
    let c = &h.core;
    let now = at(NOW);
    year_home(c, now, now - 150 * DAY).await;
    roll_at(c, now).await;
    let h2 = FIRST_HOME.to_owned();
    c.db.call(move |dbs| redo_from(dbs, &h2, 5)).await.unwrap();
    assert!(stored(c, FIRST_HOME).await.0 > 0);
    crate::building::moves::delete_history(c, FIRST_HOME, &[], &[])
        .await
        .unwrap();
    assert_eq!(stored(c, FIRST_HOME).await, (0, None));
    // A package's import ends with every day of its home marked.
    redo(c, FIRST_HOME, i64::MIN).await;
    roll_at(c, now).await;
    assert!(stored(c, FIRST_HOME).await.0 >= 365);
}

/// `stats.db` of format 1 gets the day rollup's tables at start, format 2,
/// its rows untouched.
#[test]
fn a_format_1_stats_db_gets_the_rollup_s_tables() {
    let dir = std::env::temp_dir().join(format!("homesm-days-{}-{}", std::process::id(), now_ms()));
    std::fs::create_dir_all(dir.join("history")).unwrap();
    let path = dir.join("stats.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        let one = crate::db::STATS_TABLES
            .split(';')
            .filter(|s| !s.contains("energy_"))
            .collect::<Vec<_>>()
            .join(";");
        c.execute_batch(&one).unwrap();
        c.execute_batch(
            "INSERT INTO meta (key, value) VALUES ('format', '1');
             INSERT INTO stat_hour (d, value_id, start, sum) VALUES (0, 1, 0, 5);",
        )
        .unwrap();
    }
    let layout = crate::db::upgrade::stats_layout(&path).unwrap();
    assert_eq!(layout, crate::db::upgrade::Layout::One);
    crate::db::upgrade::run(&dir, layout, now_ms()).unwrap();
    assert_eq!(
        crate::db::upgrade::stats_layout(&path).unwrap(),
        crate::db::upgrade::Layout::Current
    );
    let c = rusqlite::Connection::open(&path).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM energy_day", [], |r| r.get(0))
        .unwrap();
    let rows: i64 = c
        .query_row("SELECT count(*) FROM stat_hour", [], |r| r.get(0))
        .unwrap();
    assert_eq!((n, rows), (0, 1));
    drop(c);
    let _ = std::fs::remove_dir_all(dir);
}

/// The peak of the bytes Rust holds on this thread, the database thread
/// and the reader's while `figures` answers `q` for `p` at `now` and the
/// answer becomes the body's text, after one answer to warm what is kept
/// between answers: the answer's own work, without the router the test's
/// `call` builds anew for each request.
async fn own_peak(c: &Arc<Core>, p: &Principal, q: &str, now: i64) -> isize {
    use super::super::quarters::tests::counting;
    figures_of(c, p, q, now).await;
    c.db.call(|_| {
        counting::here(true);
        Ok(())
    })
    .await
    .unwrap();
    counting::here(true);
    counting::start();
    let a = figures_of(c, p, q, now).await;
    drop(serde_json::to_vec(&a).unwrap());
    drop(a);
    let peak = counting::peak();
    counting::here(false);
    c.db.call(|_| {
        counting::here(false);
        Ok(())
    })
    .await
    .unwrap();
    peak
}

/// The memory bench (Decision 10): a year of 30 meters, each with its
/// hourly rows and the 5-minute rows of the last 10 days, priced by a
/// device whose price moves every quarter hour (the kept days priced by
/// quarter hours), a grid, the sun, a battery and a charger among them:
/// `GET /energy?period=year`'s peak from the documents, counted as 28b's
/// bench counts (the test's thread, the database thread, the reader's
/// thread and the answer's blocking thread). The same year from the
/// hourly rows, and the year's CSV, measured beside it. Printed with
/// `--nocapture`.
// The guard keeps the allocation counter to this test alone, the whole test long.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_year_of_thirty_meters_from_documents_is_measured() {
    use super::super::quarters::tests::counting;
    let _one = counting::one();
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let mut list: Vec<proto::Device> = (0..30)
        .map(|i| {
            device(
                &format!("m{i:02}"),
                "plug",
                &["onoff", "power_measurement", "energy_meter"],
            )
        })
        .collect();
    list.push(
        proto::Device::new(
            "prices",
            vec![Identifier::new("zigbee_ieee", "prices")],
            Availability::Online,
            vec![Part::new(
                "now",
                vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
            )],
        )
        .kind("power_grid")
        .model("Test"),
    );
    c.module_devices(MODULE, list, true);
    // A grid, the sun, a battery and a charger beside the plugs (review
    // B.9), so the answer's balance is measured too.
    for (i, r) in [
        (0, Role::Grid),
        (1, Role::Solar),
        (2, Role::Battery),
        (3, Role::Charger),
    ] {
        set_energy(c, &id_of(c, &format!("m{i:02}")), "main", role(r));
    }
    let prices = id_of(c, "prices");
    let meters: Vec<i64> = (0..30)
        .map(|i| value_of(c, &id_of(c, &format!("m{i:02}")), "energy_meter", "imported"))
        .collect();
    let key = (
        prices.clone(),
        "now".to_owned(),
        "electricity_price".to_owned(),
        "price".to_owned(),
    );
    let price_now = lock(&c.model).value_id(&key).0;
    let now = at(NOW);
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let to = now - now.rem_euclid(HOUR);
    let from = periods::midnight(&tz, tz.local_day(now) - 370);
    let kept = history::five_min_kept_from(now);
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut hour = tx
                .prepare(&format!(
                    "INSERT INTO stat_hour (d, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 12)",
                    crate::db::HOUR_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            let mut five = tx
                .prepare(&format!(
                    "INSERT INTO stat_5min (q, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 1)",
                    crate::db::FIVE_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            let mut t = from;
            while t < to {
                let q = |i: i64| 0.1 + 0.05 * ((t / HOUR + i) % 4) as f64;
                hour.execute(params![price_now, t, (q(0) + q(1) + q(2) + q(3)) / 4.0, None::<f64>, q(3)])
                    .map_err(|e| e.to_string())?;
                for (k, v) in meters.iter().enumerate() {
                    hour.execute(params![v, t, None::<f64>, 120.0, 0.0])
                        .map_err(|e| e.to_string())?;
                    if t >= kept {
                        for s in 0..12 {
                            let wh = if (s + k as i64) % 12 < 3 { 30.0 } else { 3.0 };
                            five.execute(params![v, t + s * 5 * MINUTE, None::<f64>, wh, 0.0])
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                if t >= kept {
                    for i in 0..4 {
                        five.execute(params![price_now, t + i * QUARTER, q(i), None::<f64>, q(i)])
                            .map_err(|e| e.to_string())?;
                    }
                }
                t += HOUR;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::device(&prices, 0.2, "EUR", Some(0.5))));
    let q = "period=year";
    let p = asker(c, &amy);
    let t0 = std::time::Instant::now();
    let a = figures_of(c, &p, q, now).await;
    let hours_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let own_hours = own_peak(c, &p, q, now).await;
    let t0 = std::time::Instant::now();
    let calls = roll_at(c, now).await;
    let roll_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let own_docs = own_peak(c, &p, q, now).await;
    let own_month = own_peak(c, &p, "period=month", now).await;
    let t0 = std::time::Instant::now();
    let b = figures_of(c, &p, q, now).await;
    let own_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_same(&a, &b);
    assert!(
        b["quarter_priced_hours"].as_i64().unwrap_or_default() > 200,
        "{b}"
    );
    // The year's CSV, read to its end, each piece let go of as it comes.
    let export = |c: Arc<Core>, p: Principal| async move {
        let r = super::super::export::export_at(
            c,
            p,
            query("period=year"),
            now,
            std::time::Duration::from_secs(30),
        )
        .await
        .map_err(|e| e.message)
        .unwrap();
        let mut body = r.into_body().into_data_stream();
        let mut lines = 0;
        while let Some(piece) = futures_util::StreamExt::next(&mut body).await {
            lines += piece.unwrap().iter().filter(|b| **b == b'\n').count();
        }
        lines
    };
    export(c.clone(), asker(c, &amy)).await;
    counting::here(true);
    c.db.call(|_| {
        counting::here(true);
        Ok(())
    })
    .await
    .unwrap();
    counting::start();
    let lines = export(c.clone(), asker(c, &amy)).await;
    let by_csv = counting::peak();
    counting::here(false);
    c.db.call(|_| {
        counting::here(false);
        Ok(())
    })
    .await
    .unwrap();
    let year = periods::holding(&tz, periods::Kind::Year, now);
    let hours_of_year = (to - year.from.max(from)) / HOUR;
    assert_eq!(
        lines as i64,
        30 * hours_of_year + 1,
        "every hour of every meter, and the header"
    );
    let (doc_bytes, sum_bytes): (i64, i64) =
        c.db.call(|dbs| {
            let each = |sql: &str| {
                dbs.stats
                    .query_row(sql, [], |r| r.get(0))
                    .map_err(|e| e.to_string())
            };
            Ok((
                each("SELECT sum(length(doc)) / count(*) FROM energy_day")?,
                each("SELECT sum(length(sum)) / count(*) FROM energy_sum")?,
            ))
        })
        .await
        .unwrap();
    println!(
        "a year of 30 meters, the answer's own work: from documents {own_docs} B at its peak, {own_ms:.0} ms; from hourly rows {own_hours} B; \
         this month from documents {own_month} B; the first answer from hourly rows {hours_ms:.0} ms; \
         its documents made in {calls} calls, {roll_ms:.0} ms, {doc_bytes} B a day and its summary {sum_bytes} B; the year's CSV {by_csv} B at its peak, {lines} lines"
    );
    // Counted with the answer's blocking thread and the balance of a grid,
    // the sun, a battery and a charger (review B.9): 3.3 MB by day, within
    // Decision 10's 4 MiB; this guards against it growing.
    assert!(own_docs < 4 * 1024 * 1024, "{own_docs} B");
    assert!(by_csv < 4 * 1024 * 1024, "{by_csv} B");
    // Decision 10's asks, as the page and the headline make them: each one's
    // time (the median of the runs) and its peak.
    // A few runs in a test build that is not optimised: the check's.
    let runs: usize = std::env::var("HOMESM_BENCH_RUNS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) { 2 } else { 15 });
    let mut lines = Vec::new();
    for (name, q) in [
        ("the year by month", "period=year&group=month"),
        ("the year by day", "period=year"),
        ("the month", "period=month"),
    ] {
        let (ms, peak) = bench_of(c, runs, async || figures_of(c, &p, q, now).await).await;
        lines.push(format!("{name} ({q}): {ms:.2} ms, {peak} B at its peak"));
        // The year as the page asks it, by month, from its month
        // summaries: 0.7 MB, within this machine's target of 2.5 MB for
        // Decision 10's 4 MB on the smallest hub; this guards against it
        // growing.
        if q == "period=year&group=month" {
            assert!(peak < 1_000_000, "{peak} B");
        }
    }
    // The year by month from its days alone, the month summaries taken
    // away: its time, and where its answer differs from the one by month
    // summaries (the last bit of a sum added in another order, if it shows).
    let q = "period=year&group=month";
    let by_months = figures_of(c, &p, q, now).await;
    let run = async |sql: &'static str| {
        c.db.call(move |dbs| dbs.stats.execute_batch(sql).map_err(|e| e.to_string()))
            .await
            .unwrap()
    };
    run("CREATE TEMP TABLE kept_months AS SELECT * FROM energy_month; DELETE FROM energy_month;").await;
    let by_days = figures_of(c, &p, q, now).await;
    let (ms, peak) = bench_of(c, runs, async || figures_of(c, &p, q, now).await).await;
    run("INSERT INTO energy_month SELECT * FROM kept_months; DROP TABLE kept_months;").await;
    let mut moved = Vec::new();
    exact(&by_days, &by_months, "", &mut moved);
    lines.push(format!(
        "the year by month from its days ({q}): {ms:.2} ms, {peak} B at its peak; by month summaries, figures that differ: {}",
        if moved.is_empty() { "none".to_owned() } else { moved.join(", ") }
    ));
    // With HOMESM_BENCH_JSON, the answers written to that folder, to be
    // compared with another build's.
    if let Ok(dir) = std::env::var("HOMESM_BENCH_JSON") {
        let year = figures_of(c, &p, "period=year", now).await;
        let month = figures_of(c, &p, "period=month", now).await;
        for (name, v) in [
            ("year-by-month.json", &by_months),
            ("year-by-month-from-days.json", &by_days),
            ("year.json", &year),
            ("month.json", &month),
        ] {
            std::fs::write(
                std::path::Path::new(&dir).join(name),
                serde_json::to_vec_pretty(v).unwrap(),
            )
            .unwrap();
        }
    }
    let first = std::time::Instant::now();
    super::super::headline::of(c, &p, now)
        .await
        .map_err(|e| e.message)
        .unwrap();
    let first_ms = first.elapsed().as_secs_f64() * 1000.0;
    let (ms, peak) = bench_of(c, runs, async || {
        super::super::headline::of(c, &p, now)
            .await
            .map_err(|e| e.message)
            .unwrap()
    })
    .await;
    lines.push(format!(
        "the headline: {ms:.2} ms, {peak} B at its peak (the first, its third figure worked out: {first_ms:.2} ms)"
    ));
    // The headline with its usual's days worked out each time, as the first
    // of a day does (energy/usual_days.rs).
    let (ms, peak) = bench_of(c, runs, async || {
        lock(&c.history).usual_days.clear();
        super::super::headline::of(c, &p, now)
            .await
            .map_err(|e| e.message)
            .unwrap()
    })
    .await;
    lines.push(format!(
        "the headline, its usual's days worked out: {ms:.2} ms, {peak} B at its peak"
    ));
    // At every hour of the day, to the byte the headline worked out without
    // the days kept: their quarter-hour pricing and balance by 5-minute
    // steps (the week before) and by hours (the weeks before that).
    // And a week and two later, a day kept with its 5-minute rows worked
    // out again once they are gone.
    let midnight = periods::midnight(&tz, tz.local_day(now));
    let later = [now + 7 * DAY, now + 14 * DAY];
    for t in (0..24).map(|k| midnight + k * HOUR + 20 * MINUTE).chain(later) {
        let kept = super::super::headline::of(c, &p, t)
            .await
            .map_err(|e| e.message)
            .unwrap();
        super::super::usual_days::off(true);
        let fresh = super::super::headline::of(c, &p, t)
            .await
            .map_err(|e| e.message)
            .unwrap();
        super::super::usual_days::off(false);
        assert_eq!(
            serde_json::to_string(&kept).unwrap(),
            serde_json::to_string(&fresh).unwrap(),
            "{}",
            format_rfc3339(t)
        );
    }
    // The year with a capacity fee on each basis, as the page asks it.
    for basis in [
        tariffs::Basis::Top3HoursMonth,
        tariffs::Basis::TopQuarterHourMonth,
        tariffs::Basis::Mean12MonthlyPeaks,
    ] {
        {
            let mut m = lock(&c.model);
            let Some((t, _)) = m.tariffs.of(FIRST_HOME) else {
                panic!("the bench's tariffs")
            };
            let mut t = (*t).clone();
            for x in t
                .media
                .get_mut(tariffs::ELECTRICITY)
                .map(|m| m.tariffs.iter_mut())
                .into_iter()
                .flatten()
            {
                x.capacity_fee = Some(tariffs::CapacityFee {
                    charge: tariffs::CapacityCharge::PerKw(4.2),
                    basis,
                    per: None,
                    min_kw: None,
                });
            }
            m.tariffs.set(FIRST_HOME, Some(t));
        }
        let q = "period=year&group=month";
        let v = figures_of(c, &p, q, now).await;
        assert!(
            v["capacity"]["fee"].as_f64().unwrap_or_default() > 0.0,
            "{basis:?}: {v}"
        );
        let (ms, peak) = bench_of(c, runs, async || figures_of(c, &p, q, now).await).await;
        lines.push(format!(
            "the year by month with a capacity fee, {basis:?}: {ms:.2} ms, {peak} B at its peak"
        ));
    }
    println!("Decision 10's asks, {runs} runs each:\n  {}", lines.join("\n  "));
}

/// Where two answers differ, field by field, to the last digit.
fn exact(a: &Json, b: &Json, at: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Json::Object(x), Json::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let none = Json::Null;
                exact(
                    x.get(k).unwrap_or(&none),
                    y.get(k).unwrap_or(&none),
                    &format!("{at}/{k}"),
                    out,
                );
            }
        }
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                exact(p, q, &format!("{at}/{i}"), out);
            }
        }
        _ if a == b => {}
        _ => out.push(format!("{at}: {a} and {b}")),
    }
}

/// The bench's figures of one ask: the median time of `runs` answers after
/// one to warm what is kept between answers, and the peak of the bytes held
/// in one more answer and its body's text, counted as [`own_peak`] counts.
async fn bench_of(c: &Arc<Core>, runs: usize, ask: impl AsyncFn() -> Json) -> (f64, isize) {
    use super::super::quarters::tests::counting;
    ask().await;
    let mut times = Vec::with_capacity(runs);
    for _ in 0..runs.max(1) {
        let t = std::time::Instant::now();
        let a = ask().await;
        drop(serde_json::to_vec(&a).unwrap());
        drop(a);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    c.db.call(|_| {
        counting::here(true);
        Ok(())
    })
    .await
    .unwrap();
    counting::here(true);
    counting::start();
    let a = ask().await;
    drop(serde_json::to_vec(&a).unwrap());
    drop(a);
    let peak = counting::peak();
    counting::here(false);
    c.db.call(|_| {
        counting::here(false);
        Ok(())
    })
    .await
    .unwrap();
    (median, peak)
}

// ------------------------------------------------------------------ the rollup by roles

use crate::energy::roles::{PartEnergy, PartRef as RoleRef, Role, Swap};

/// The value of a device's part.
fn value_in(c: &Core, device: &str, part: &str, cap: &str, value: &str) -> i64 {
    let key = (
        device.to_owned(),
        part.to_owned(),
        cap.to_owned(),
        value.to_owned(),
    );
    lock(&c.model).value_id(&key).0
}

/// A part's energy settings in the model.
fn set_energy(c: &Core, device: &str, part: &str, e: PartEnergy) {
    if let Some(d) = lock(&c.model).devices.get_mut(device) {
        d.parts.entry(part.to_owned()).or_default().energy = Some(e);
    }
}

fn role(r: Role) -> PartEnergy {
    PartEnergy {
        role: Some(r),
        ..PartEnergy::default()
    }
}

fn under(device: &str) -> PartEnergy {
    PartEnergy {
        parent: Some(RoleRef::new(device, "main")),
        ..PartEnergy::default()
    }
}

/// A person who sees only `devices` of the home.
async fn seer(c: &Arc<Core>, name: &str, devices: &[&String]) -> Principal {
    let id = person(
        c,
        name,
        Rights {
            home: Right::None,
            devices: devices.iter().map(|d| ((*d).clone(), Right::See)).collect(),
            ..Rights::default()
        },
    )
    .await;
    asker(c, &id)
}

/// The hours of the eleven days before [`NOW`], each with the energy
/// `each(hour)` of each value: `(value, start, Wh)`.
fn days_of_rows(values: &[i64], each: impl Fn(usize, i64) -> f64) -> Vec<(i64, i64, f64, Option<f64>, u32)> {
    days_of_rows_over(values, 11, each)
}

/// [`days_of_rows`] over the `days` days before [`NOW`].
fn days_of_rows_over(
    values: &[i64],
    days: i64,
    each: impl Fn(usize, i64) -> f64,
) -> Vec<(i64, i64, f64, Option<f64>, u32)> {
    let now = at(NOW);
    let first = now - now.rem_euclid(DAY) - days * DAY;
    let mut out = Vec::new();
    let mut t = first;
    while t < now - now.rem_euclid(HOUR) {
        for (k, v) in values.iter().enumerate() {
            let x = each(k, t);
            if x > 0.0 {
                out.push((*v, t, x, None, 0));
            }
        }
        t += HOUR;
    }
    out
}

/// What each of `who` is answered for the month and the week asked at
/// [`NOW`] is the same whether its closed days come from their hourly rows
/// (before the rollup) or from their documents (after it), field by field.
async fn closed_equals_running(c: &Arc<Core>, who: &[&Principal]) -> Vec<Json> {
    let now = at(NOW);
    let qs = ["period=month", "period=week", "period=month&group=month"];
    let mut before = Vec::new();
    for p in who {
        for q in qs {
            before.push(figures_of(c, p, q, now).await);
        }
    }
    assert_eq!(stored(c, FIRST_HOME).await.0, 0, "no document yet");
    roll_at(c, now).await;
    assert!(stored(c, FIRST_HOME).await.0 >= 10, "the closed days stored");
    let mut i = 0;
    for p in who {
        for q in qs {
            let b = figures_of(c, p, q, now).await;
            let mut out = Vec::new();
            same(&before[i], &b, "", &mut out);
            assert!(out.is_empty(), "{q}, {}: {}", p.person, out.join("\n"));
            i += 1;
        }
    }
    before
}

/// A circuit and its plugs below a grid meter, seen by three people: the
/// one who sees every part, one who sees a plug and not its circuit (the
/// plug at the top for them, the circuit inside the rest), one who sees
/// the circuit and the other plug. A closed day answers as the running day
/// does for each; a role change makes the days again, and they answer by
/// the new tree from their hourly rows meanwhile, then from the documents
/// made again.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_for_a_circuit_and_its_plugs_and_two_viewers() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["energy_meter"]),
            device("circuit", "switch", &["energy_meter"]),
            device("p1", "plug", &["energy_meter"]),
            device("p2", "plug", &["energy_meter"]),
        ],
        true,
    );
    let ids = ["mains", "circuit", "p1", "p2"].map(|d| id_of(c, d));
    set_energy(c, &ids[0], "main", role(Role::Grid));
    set_energy(c, &ids[2], "main", under(&ids[1]));
    let values: Vec<i64> = ids
        .iter()
        .map(|d| value_of(c, d, "energy_meter", "imported"))
        .collect();
    let out = value_of(c, &ids[0], "energy_meter", "exported");
    let mut rows = days_of_rows(&values, |k, t| {
        let h = (t.rem_euclid(DAY) / HOUR) as f64;
        [1000.0 + 10.0 * h, 400.0, 150.0 + h, 100.0][k]
    });
    rows.extend(days_of_rows(&[out], |_, t| {
        if (t.rem_euclid(DAY) / HOUR) == 13 {
            50.0
        } else {
            0.0
        }
    }));
    hours(c, rows).await;
    let amy = asker(c, &pa);
    let bo = seer(c, "bo", &[&ids[0], &ids[2]]).await;
    let cy = seer(c, "cy", &[&ids[0], &ids[1], &ids[3]]).await;
    let answers = closed_equals_running(c, &[&amy, &bo, &cy]).await;
    // The same home for everyone, the rest less what each sees at the top.
    let wh = |v: &Json, k: &str| v[k]["wh"].as_f64().unwrap_or(f64::NAN);
    let top = |v: &Json| -> f64 {
        v["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p.get("parent").is_none())
            .filter_map(|p| p["wh"].as_f64())
            .sum()
    };
    for a in [&answers[3], &answers[6]] {
        assert!((wh(&answers[0], "home") - wh(a, "home")).abs() < 0.1, "{a}");
        assert!((wh(a, "rest") + top(a) - wh(a, "home")).abs() < 0.5, "{a}");
    }
    let plug = |v: &Json| {
        v["parts"]
            .as_array()
            .and_then(|l| l.iter().find(|p| p["device"] == ids[2].as_str()))
            .cloned()
            .unwrap_or(Json::Null)
    };
    assert_eq!(plug(&answers[0])["parent"]["device"], ids[1].as_str());
    assert!(plug(&answers[3]).get("parent").is_none(), "at the top for bo");
    // A role change makes the days again: the answer by the new tree, from
    // the hourly rows meanwhile, then from the documents made again.
    let now = at(NOW);
    let r = call(
        c,
        As::Cookie(&session(c, &pa)),
        None,
        "PATCH",
        &format!("/devices/{}", ids[3]),
        Some(
            json!({ "parts": { "main": { "energy": { "parent": { "device": ids[1], "part": "main" } } } } }),
        ),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(stored(c, FIRST_HOME).await.1.is_some(), "marked to be made again");
    let meanwhile = figures_of(c, &amy, "period=month", now).await;
    let p2 = |v: &Json| {
        v["parts"]
            .as_array()
            .and_then(|l| l.iter().find(|p| p["device"] == ids[3].as_str()))
            .cloned()
            .unwrap_or(Json::Null)
    };
    assert_eq!(p2(&meanwhile)["parent"]["device"], ids[1].as_str(), "{meanwhile}");
    roll_at(c, now).await;
    assert_eq!(stored(c, FIRST_HOME).await.1, None);
    assert_same(&meanwhile, &figures_of(c, &amy, "period=month", now).await);
}

/// A meter replaced inside a day and another across days (at a midnight),
/// with a plug below the first: a closed day answers as the running day
/// does, the day with the replacement from its hourly rows.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_across_replacements() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("a", "switch", &["energy_meter"]),
            device("b", "switch", &["energy_meter"]),
            device("cc", "switch", &["energy_meter"]),
            device("plug", "plug", &["energy_meter"]),
        ],
        true,
    );
    let ids = ["a", "b", "cc", "plug"].map(|d| id_of(c, d));
    let now = at(NOW);
    let midnight = now - now.rem_euclid(DAY);
    let (s1, s2) = (midnight - 6 * DAY + 14 * HOUR + 20 * MINUTE, midnight - 3 * DAY);
    set_energy(
        c,
        &ids[0],
        "main",
        PartEnergy {
            until: Some(s1),
            ..PartEnergy::default()
        },
    );
    set_energy(
        c,
        &ids[1],
        "main",
        PartEnergy {
            replaces: Some(Swap {
                device: ids[0].clone(),
                part: "main".into(),
                at: s1,
            }),
            until: Some(s2),
            ..PartEnergy::default()
        },
    );
    set_energy(
        c,
        &ids[2],
        "main",
        PartEnergy {
            replaces: Some(Swap {
                device: ids[1].clone(),
                part: "main".into(),
                at: s2,
            }),
            ..PartEnergy::default()
        },
    );
    set_energy(c, &ids[3], "main", under(&ids[0]));
    let values: Vec<i64> = ids
        .iter()
        .map(|d| value_of(c, d, "energy_meter", "imported"))
        .collect();
    hours(c, days_of_rows(&values, |k, _| [500.0, 600.0, 700.0, 100.0][k])).await;
    let amy = asker(c, &pa);
    let answers = closed_equals_running(c, &[&amy]).await;
    assert!(
        answers[0]["flags"]["replaced"].as_i64().unwrap_or(0) >= 2,
        "{}",
        answers[0]
    );
}

/// A helper on a part that measures power alone, and one on a part with a
/// meter of its own (counting until the meter's first hour): a closed day
/// answers as the running day does.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_for_a_helper_and_its_part() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &pa);
    c.module_devices(
        MODULE,
        vec![
            device("heater", "switch", &["power_measurement"]),
            device("kettle", "plug", &["power_measurement", "energy_meter"]),
        ],
        true,
    );
    let ids = ["heater", "kettle"].map(|d| id_of(c, d));
    let mut helpers = Vec::new();
    for d in &ids {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/devices/helpers",
            Some(json!({ "type": "energy", "name": format!("Energy of {d}"), "inputs": [{ "device": d, "part": "main", "capability": "power_measurement", "value": "power" }] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        helpers.push(r.json["id"].as_str().unwrap_or_default().to_owned());
    }
    let now = at(NOW);
    let meter_from = now - now.rem_euclid(DAY) - 5 * DAY;
    let values: Vec<i64> = helpers
        .iter()
        .map(|d| value_of(c, d, "energy_meter", "imported"))
        .chain([value_of(c, &ids[1], "energy_meter", "imported")])
        .collect();
    hours(
        c,
        days_of_rows(&values, |k, t| match k {
            0 => 2000.0,
            1 => 300.0,
            _ if t >= meter_from => 310.0,
            _ => 0.0,
        }),
    )
    .await;
    let amy = asker(c, &pa);
    closed_equals_running(c, &[&amy]).await;
}

/// Three grid parts netted, one of them returning in the afternoons, and a
/// fridge below them: a closed day answers as the running day does, drawn
/// and returned netted.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_for_three_netted_grid_parts() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("l1", "energy_meter", &["energy_meter"]),
            device("l2", "energy_meter", &["energy_meter"]),
            device("l3", "energy_meter", &["energy_meter"]),
            device("fridge", "plug", &["energy_meter"]),
        ],
        true,
    );
    let ids = ["l1", "l2", "l3", "fridge"].map(|d| id_of(c, d));
    for d in &ids[..3] {
        set_energy(c, d, "main", role(Role::Grid));
    }
    let ins: Vec<i64> = ids
        .iter()
        .map(|d| value_of(c, d, "energy_meter", "imported"))
        .collect();
    let out = value_of(c, &ids[2], "energy_meter", "exported");
    let afternoon = |t: i64| (12..17).contains(&(t.rem_euclid(DAY) / HOUR));
    let mut rows = days_of_rows(&ins, |k, t| match k {
        2 if afternoon(t) => 0.0,
        _ => [500.0, 300.0, 200.0, 100.0][k],
    });
    rows.extend(days_of_rows(
        &[out],
        |_, t| if afternoon(t) { 1200.0 } else { 0.0 },
    ));
    hours(c, rows).await;
    let amy = asker(c, &pa);
    let a = closed_equals_running(c, &[&amy]).await;
    assert_eq!(a[0]["grid"]["netted"], true, "{}", a[0]);
    assert!(
        a[0]["grid"]["returned_wh"].as_f64().unwrap_or(0.0) > 0.0,
        "{}",
        a[0]
    );
}

/// A Fronius GEN24 (a solar inverter: `solar` and `battery` of power alone
/// with their kinds, `grid` counting both ways), its roles answered: a
/// closed day answers as the running day does.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_for_a_gen24() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let part = |p: &str, caps: &[&str], kind: &str| {
        Part::new(p, caps.iter().map(|x| PartCapability::new(x)).collect()).kind(kind.to_owned())
    };
    c.module_devices(
        MODULE,
        vec![
            proto::Device::new(
                "gen24",
                vec![Identifier::new("zigbee_ieee", "gen24")],
                Availability::Online,
                vec![
                    part("solar", &["power_measurement"], "solar_inverter"),
                    part("battery", &["power_measurement"], "home_battery"),
                    part("grid", &["energy_meter"], "grid_meter"),
                ],
            )
            .kind("solar_inverter")
            .model("Test"),
            device("fridge", "plug", &["energy_meter"]),
        ],
        true,
    );
    let (gen24, fridge) = (id_of(c, "gen24"), id_of(c, "fridge"));
    set_energy(c, &gen24, "grid", role(Role::Grid));
    set_energy(c, &gen24, "solar", role(Role::Solar));
    set_energy(c, &gen24, "battery", role(Role::Battery));
    let values = [
        value_in(c, &gen24, "grid", "energy_meter", "imported"),
        value_in(c, &gen24, "grid", "energy_meter", "exported"),
        value_of(c, &fridge, "energy_meter", "imported"),
    ];
    let day = |t: i64| (9..16).contains(&(t.rem_euclid(DAY) / HOUR));
    hours(
        c,
        days_of_rows(&values, |k, t| match (k, day(t)) {
            (0, false) => 400.0,
            (1, true) => 800.0,
            (2, _) => 100.0,
            _ => 0.0,
        }),
    )
    .await;
    let amy = asker(c, &pa);
    let a = closed_equals_running(c, &[&amy]).await;
    assert!(
        a[0]["grid"]["returned_wh"].as_f64().unwrap_or(0.0) > 0.0,
        "{}",
        a[0]
    );
}

/// The profile by roles: `grid` the energy drawn netted across two grid
/// parts by the 5 minutes (one drawing 10 Wh, one returning 4 Wh: 6 Wh, 72
/// W), `home` the balance; and the CSV each part's own count.
#[tokio::test]
async fn the_profile_and_the_csv_by_roles() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("l1", "energy_meter", &["energy_meter"]),
            device("l2", "energy_meter", &["energy_meter"]),
        ],
        true,
    );
    let ids = ["l1", "l2"].map(|d| id_of(c, d));
    for d in &ids {
        set_energy(c, d, "main", role(Role::Grid));
    }
    let (in1, out2) = (
        value_of(c, &ids[0], "energy_meter", "imported"),
        value_of(c, &ids[1], "energy_meter", "exported"),
    );
    let now = at(NOW);
    // Yesterday, in the home's time zone.
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let local = tz.local_day(now) - 1;
    let start = periods::midnight(&tz, local);
    let mut fives = Vec::new();
    let mut t = start;
    while t < start + DAY {
        fives.push((in1, t, 10.0));
        fives.push((out2, t, 4.0));
        t += 5 * MINUTE;
    }
    fives_in(c, fives).await;
    let mut rows = Vec::new();
    let mut t = start;
    while t < start + DAY {
        rows.push((in1, t, 120.0, None, 0));
        rows.push((out2, t, 48.0, None, 0));
        t += HOUR;
    }
    hours(c, rows).await;
    let amy = asker(c, &pa);
    let day = super::super::profile::day_text(local);
    let p = super::super::profile::answer(c, &amy, Some(&day), now)
        .await
        .map_err(|e| e.message)
        .unwrap();
    assert_eq!(p["streams"]["grid"][0], 72.0, "{p}");
    assert_eq!(p["streams"]["home"][0], 72.0, "{p}");
    let r = call(
        c,
        As::Cookie(&session(c, &pa)),
        None,
        "GET",
        &format!(
            "/energy/export?period=day&at={}",
            homesm_base::time::format_rfc3339(start + 12 * HOUR)
        ),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let lines: Vec<&str> = r.text.lines().skip(1).collect();
    assert!(
        lines.iter().any(|l| l.contains(&ids[0]) && l.contains(",120,")),
        "{}",
        r.text
    );
    assert!(
        !lines.iter().any(|l| l.contains(&ids[1])),
        "l2 drew nothing: {}",
        r.text
    );
}

/// A bill checked against the net total: the energy drawn's cost and the
/// standing charges less the credit for energy returned.
#[tokio::test]
async fn a_bill_is_checked_against_the_net_total_with_its_credit() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &pa);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    set_energy(c, &mains, "main", role(Role::Grid));
    let fixed =
        |x: f64| json!({ "tariffs": [{ "valid_from": null, "price": { "kind": "fixed", "per_unit": x } }] });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(json!({ "currency": "EUR", "media": { "electricity": fixed(0.3), "electricity_export": fixed(0.1) } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let (imp, exp) = (
        value_of(c, &mains, "energy_meter", "imported"),
        value_of(c, &mains, "energy_meter", "exported"),
    );
    hours(
        c,
        days_of_rows(&[imp, exp], |k, t| {
            match (k, (12..15).contains(&(t.rem_euclid(DAY) / HOUR))) {
                (0, false) => 500.0,
                (1, true) => 1000.0,
                _ => 0.0,
            }
        }),
    )
    .await;
    let now = at(NOW);
    roll_at(c, now).await;
    let amy = asker(c, &pa);
    let a = figures_of(c, &amy, "period=month", now).await;
    let credit = a["grid"]["credit"].as_f64().unwrap_or(0.0);
    assert!(credit > 0.0, "{a}");
    let net = a["cost"].as_f64().unwrap_or(f64::NAN);
    assert!(
        (net - (a["energy_cost"].as_f64().unwrap_or(0.0) - credit)).abs() < 1e-3,
        "{a}"
    );
    let bill = super::super::bills::Bill {
        id: "b_1".into(),
        medium: "electricity".into(),
        from: 0,
        to: 0,
        amount: net,
        energy_kwh: None,
        fixed: None,
        note: None,
        added: 0,
        by: None,
    };
    let check = super::super::bills::check_of(&bill, &a, 0);
    assert_eq!(check["cost"], a["cost"], "{check}");
    assert_eq!(check["difference"]["cost"], 0.0, "{check}");
}

/// A home with a grid meter, a solar inverter, a home battery with a
/// capacity of 10 kWh and its level, a car charger, a fridge, the grid's
/// carbon intensity and a price of 0.25 a kWh, over the eleven days before
/// [`NOW`]: the grid charges the battery and the car at night, the sun runs
/// the home, charges the battery and returns the rest by day, the battery
/// runs the home in the evening. Answers the administrator's id.
async fn battery_home(c: &Arc<Core>) -> String {
    battery_home_over(c, 11).await
}

/// [`battery_home`] over the `days` days before [`NOW`].
async fn battery_home_over(c: &Arc<Core>, days: i64) -> String {
    let pa = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("mains", "grid_meter", &["energy_meter"]),
            device("pv", "solar_inverter", &["energy_meter"]),
            device("bat", "home_battery", &["energy_meter", "energy_storage"]),
            device("car", "ev_charger", &["energy_meter"]),
            device("fridge", "plug", &["energy_meter"]),
            device("co2", "sensor", &["carbon_intensity"]),
        ],
        true,
    );
    let ids = ["mains", "pv", "bat", "car", "fridge", "co2"].map(|d| id_of(c, d));
    set_energy(c, &ids[0], "main", role(Role::Grid));
    set_energy(c, &ids[1], "main", role(Role::Solar));
    set_energy(
        c,
        &ids[2],
        "main",
        PartEnergy {
            role: Some(Role::Battery),
            capacity_wh: Some(10_000.0),
            ..PartEnergy::default()
        },
    );
    set_energy(c, &ids[3], "main", role(Role::Charger));
    let t = tariffs::parse(
        &json!({ "currency": "EUR", "media": { "electricity": { "tariffs": [
            { "valid_from": null, "price": { "kind": "fixed", "per_unit": 0.25 } },
        ] } } }),
        false,
    )
    .unwrap();
    lock(&c.model).tariffs.set(FIRST_HOME, Some(t));
    let values = [
        value_of(c, &ids[0], "energy_meter", "imported"),
        value_of(c, &ids[0], "energy_meter", "exported"),
        value_of(c, &ids[1], "energy_meter", "exported"),
        value_of(c, &ids[2], "energy_meter", "imported"),
        value_of(c, &ids[2], "energy_meter", "exported"),
        value_of(c, &ids[3], "energy_meter", "imported"),
        value_of(c, &ids[4], "energy_meter", "imported"),
        value_of(c, &ids[2], "energy_storage", "level"),
    ];
    // Night: the grid charges the battery and the car. Day: the sun runs
    // the home, charges the battery and returns the rest. Evening: the
    // battery runs the home. The level follows.
    let hour = |t: i64| t.rem_euclid(DAY) / HOUR;
    let mut rows = days_of_rows_over(&values, days, |k, t| {
        let x = hour(t);
        let (night, day, evening) = (x < 5, (9..16).contains(&x), (17..23).contains(&x));
        match k {
            0 if night => 1200.0,
            0 if !day && !evening => 150.0,
            0 if evening => 100.0,
            1 if day => 1500.0,
            2 if day => 3000.0,
            3 if night => 500.0,
            3 if day => 800.0,
            4 if evening => 450.0,
            5 if night && x < 3 => 400.0,
            6 => 100.0,
            7 => match x {
                0..5 => 30.0 + 5.0 * x as f64,
                5..9 => 54.0,
                9..16 => 54.0 + 4.0 * (x - 8) as f64,
                16 | 17 => 82.0,
                _ => 82.0 - 4.5 * (x - 17) as f64,
            },
            _ => 0.0,
        }
    });
    let co2 = value_of(c, &ids[5], "carbon_intensity", "intensity");
    rows.extend(
        days_of_rows_over(&[co2], days, |_, t| 200.0 + (hour(t) * 10) as f64)
            .into_iter()
            .map(|(v, t, x, _, f)| (v, t, 0.0, Some(x), f)),
    );
    hours(c, rows).await;
    pa
}

/// A home with a grid meter, a solar inverter, a home battery with a
/// capacity and its level, a car charger, a fridge, the grid's carbon
/// intensity and a price: the month asked at [`NOW`] answers its balance
/// (`solar`, `battery` with its losses and mix, `chargers`, `flows`,
/// `ratios`, `co2`, and the parts' and the rest's energy at what the home
/// paid) alike whether its closed days come from their hourly
/// rows or from their documents, the mix carried from day to day either
/// way.
#[tokio::test]
async fn a_closed_day_equals_the_running_day_with_a_battery() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home(c).await;
    let amy = asker(c, &pa);
    let now = at(NOW);
    let qs = ["period=month", "period=month&group=month"];
    let mut before = Vec::new();
    for q in qs {
        before.push(figures_of(c, &amy, q, now).await);
    }
    roll_at(c, now).await;
    assert!(stored(c, FIRST_HOME).await.0 >= 10, "the closed days stored");
    for (q, b) in qs.iter().zip(&before) {
        let a = figures_of(c, &amy, q, now).await;
        for key in [
            "solar", "battery", "chargers", "flows", "ratios", "co2", "days", "parts", "rest",
        ] {
            let mut out = Vec::new();
            same(&b[key], &a[key], key, &mut out);
            assert!(out.is_empty(), "{q}: {}", out.join("\n"));
        }
    }
    let a = &before[0];
    let flow = |from: &str, to: &str| {
        a["flows"]
            .as_array()
            .and_then(|l| l.iter().find(|f| f["from"] == from && f["to"] == to))
            .and_then(|f| f["wh"].as_f64())
            .unwrap_or(0.0)
    };
    assert!(
        flow("grid", "battery") > 0.0 && flow("battery", "home") > 0.0 && flow("sun", "grid") > 0.0,
        "{a}"
    );
    assert!(a["battery"]["losses_wh"].is_number(), "{a}");
    assert!(a["battery"]["mix"]["solar_share"].is_number(), "{a}");
    assert!(a["co2"]["g"].as_f64().unwrap_or(0.0) > 0.0, "{a}");
    assert!(a["chargers"][0]["solar_share"].is_number(), "{a}");
}

/// The mix is carried across each midnight: each closed day's document
/// starts from the mix the day before ended with, and a past day redone
/// (its days after it made again) starts from the mix its day before kept,
/// so every document comes back as it was.
#[tokio::test]
async fn the_mix_is_carried_across_midnight_and_kept_when_a_past_day_is_redone() {
    let h = home().await;
    let c = &h.core;
    battery_home(c).await;
    let now = at(NOW);
    roll_at(c, now).await;
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let last = tz.local_day(now) - 1;
    let docs = async || -> Vec<super::super::balance::DayBalance> {
        c.db.call(move |dbs| {
            let mut out = Vec::new();
            for day in last - 9..=last {
                if let Some(b) = doc_of(&dbs.stats, FIRST_HOME, day)?.and_then(|d| d.balance) {
                    out.push(b);
                }
            }
            Ok(out)
        })
        .await
        .unwrap()
    };
    let before = docs().await;
    assert_eq!(before.len(), 10, "ten days with their balance");
    for p in before.windows(2) {
        assert_eq!(
            p[1].mix_start, p[0].mix_end,
            "each day starts from the day before's end"
        );
    }
    assert!(
        before
            .iter()
            .any(|b| b.mix_end.sun_wh > 0.0 && b.mix_end.grid_wh > 0.0)
    );
    c.db.call(move |dbs| redo_from(dbs, FIRST_HOME, last - 4))
        .await
        .unwrap();
    roll_at(c, now).await;
    assert_eq!(docs().await, before, "a past day redone starts from the mix kept");
}

/// A battery whose device gives no capacity is offered one from its history
/// after its first week with two full cycles (from at most 10 % to at least
/// 90 % and back): 9 kWh moved over 90 points, 10 kWh, beside the person's
/// own; none before.
#[tokio::test]
async fn a_battery_is_offered_a_capacity_after_its_first_week_of_full_cycles() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &pa);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "grid_meter", &["energy_meter"]),
            device("bat", "home_battery", &["energy_meter", "energy_storage"]),
        ],
        true,
    );
    let (mains, bat) = (id_of(c, "mains"), id_of(c, "bat"));
    set_energy(c, &mains, "main", role(Role::Grid));
    set_energy(c, &bat, "main", role(Role::Battery));
    let level = value_of(c, &bat, "energy_storage", "level");
    let (charged, discharged) = (
        value_of(c, &bat, "energy_meter", "imported"),
        value_of(c, &bat, "energy_meter", "exported"),
    );
    // A full cycle from `t`: 5 % then nine hours charging 1 kWh, nine
    // discharging.
    let cycle = |t: i64| -> Vec<(i64, i64, f64, Option<f64>, u32)> {
        let mut rows = vec![(level, t, 5.0, None, 0)];
        for i in 1..=9 {
            rows.push((charged, t + i * HOUR, 1000.0, None, 0));
            rows.push((level, t + i * HOUR, 5.0 + 10.0 * i as f64, None, 0));
        }
        for i in 1..=9 {
            rows.push((discharged, t + (9 + i) * HOUR, 1000.0, None, 0));
            rows.push((level, t + (9 + i) * HOUR, 95.0 - 10.0 * i as f64, None, 0));
        }
        rows
    };
    let start = now_ms() - now_ms().rem_euclid(DAY) - 5 * DAY;
    let get = async || {
        let r = call(c, As::Cookie(&sa), None, "GET", "/energy/roles", None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let parts = r.json["parts"].as_array().cloned().unwrap_or_default();
        parts
            .into_iter()
            .find(|p| p["device"] == bat.as_str())
            .map(|p| p["capacity"].clone())
            .unwrap_or_default()
    };
    hours(c, cycle(start)).await;
    assert_eq!(
        get().await,
        json!({ "source": "none" }),
        "one cycle: none offered"
    );
    hours(c, cycle(start + 2 * DAY)).await;
    assert_eq!(get().await, json!({ "source": "none", "offered_wh": 10000.0 }));
    set_energy(
        c,
        &bat,
        "main",
        PartEnergy {
            role: Some(Role::Battery),
            capacity_wh: Some(9600.0),
            ..PartEnergy::default()
        },
    );
    assert_eq!(
        get().await,
        json!({ "wh": 9600.0, "source": "person", "offered_wh": 10000.0 })
    );
}

/// (Review A.2, A.8) A day made again once its 5-minute rows are gone keeps
/// what was netted by step while its grid parts are the same: one phase
/// drew 100 Wh in the first five minutes and another returned 100 Wh in the
/// seventh, so by step 100 Wh were drawn and 100 Wh returned, where the hour
/// nets them to nothing; with a grid part's invert changed, the day is by
/// the hour, its quarter hours dropped and no hour netted.
#[tokio::test]
async fn a_redo_after_the_five_minute_rows_keeps_what_was_netted_by_step() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![
            device("l1", "energy_meter", &["energy_meter"]),
            device("l2", "energy_meter", &["energy_meter"]),
        ],
        true,
    );
    let [l1, l2] = ["l1", "l2"].map(|d| id_of(c, d));
    for d in [&l1, &l2] {
        set_energy(c, d, "main", role(Role::Grid));
    }
    let (a_in, a_out) = (
        value_of(c, &l1, "energy_meter", "imported"),
        value_of(c, &l1, "energy_meter", "exported"),
    );
    let (b_in, b_out) = (
        value_of(c, &l2, "energy_meter", "imported"),
        value_of(c, &l2, "energy_meter", "exported"),
    );
    let now = at(NOW);
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let day = tz.local_day(now) - 2;
    let hour = periods::midnight(&tz, day) + 10 * HOUR;
    hours(
        c,
        vec![(a_in, hour, 100.0, None, 0), (b_out, hour, 100.0, None, 0)],
    )
    .await;
    let mut fives = Vec::new();
    for s in 0..12 {
        let t = hour + s * FIVE;
        fives.push((a_in, t, if s == 0 { 100.0 } else { 0.0 }));
        fives.push((a_out, t, 0.0));
        fives.push((b_in, t, 0.0));
        fives.push((b_out, t, if s == 6 { 100.0 } else { 0.0 }));
    }
    fives_in(c, fives).await;
    roll_at(c, now).await;
    let drawn = |c: &Arc<Core>| {
        let c = c.clone();
        async move {
            c.db.call(move |dbs| {
                let d = doc_of(&dbs.stats, FIRST_HOME, day)?.ok_or("no day")?;
                let x = d
                    .home_hours
                    .iter()
                    .find(|x| x.start == hour)
                    .cloned()
                    .unwrap_or_default();
                Ok((
                    x.drawn_wh,
                    x.netted,
                    d.drawn_quarters.iter().flatten().sum::<f64>(),
                ))
            })
            .await
            .unwrap()
        }
    };
    let (d0, netted0, q0) = drawn(c).await;
    assert_eq!(d0, Some(100.0), "by step");
    assert!(netted0 && q0 > 0.0);
    // The 5-minute rows gone, the day made again: the same.
    c.db.call(move |dbs| {
        dbs.stats
            .execute("DELETE FROM stat_5min", [])
            .map_err(|e| e.to_string())?;
        redo_from(dbs, FIRST_HOME, day)
    })
    .await
    .unwrap();
    roll_at(c, now).await;
    assert_eq!(drawn(c).await, (d0, netted0, q0), "kept as netted by step");
    // A grid part's invert changed: by the hour, no quarter hours.
    if let Some(e) = lock(&c.model)
        .devices
        .get_mut(&l2)
        .and_then(|d| d.parts.get_mut("main"))
        .and_then(|o| o.energy.as_mut())
    {
        e.invert = true;
    }
    c.db.call(move |dbs| redo_from(dbs, FIRST_HOME, day))
        .await
        .unwrap();
    roll_at(c, now).await;
    let (_, netted, q) = drawn(c).await;
    assert!(!netted && q == 0.0, "{netted} {q}");
}

/// The balance reads the 5-minute steps of the hours an answer works out
/// from its rows alone, never past the hour that runs: a month whose closed
/// days come from their documents reads the running day's; 5-minute rows
/// written ahead of now are never read; and the month answers the same.
#[tokio::test]
async fn the_balance_reads_the_steps_of_the_days_from_rows_alone() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    c.module_devices(
        MODULE,
        vec![
            device("grid", "energy_meter", &["energy_meter"]),
            device("sun", "energy_meter", &["energy_meter"]),
        ],
        true,
    );
    let (grid, sun) = (id_of(c, "grid"), id_of(c, "sun"));
    set_energy(c, &grid, "main", role(Role::Grid));
    set_energy(c, &sun, "main", role(Role::Solar));
    let g_in = value_of(c, &grid, "energy_meter", "imported");
    let s_out = value_of(c, &sun, "energy_meter", "exported");
    let now = at(NOW);
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let today = periods::midnight(&tz, tz.local_day(now));
    let running_end = now - now.rem_euclid(HOUR) + HOUR;
    let first = today - 3 * DAY;
    // Hourly rows to the hour that runs, 5-minute rows to two hours after
    // it: the hours ahead of now hold rows no answer may read.
    let (mut hourly, mut fives) = (Vec::new(), Vec::new());
    let mut t = first;
    while t < running_end + 2 * HOUR {
        if t < now - now.rem_euclid(HOUR) {
            hourly.push((g_in, t, 120.0, None, 0));
            hourly.push((s_out, t, 60.0, None, 0));
        }
        for s in 0..12 {
            fives.push((g_in, t + s * FIVE, 10.0));
            fives.push((s_out, t + s * FIVE, 5.0));
        }
        t += HOUR;
    }
    hours(c, hourly).await;
    fives_in(c, fives).await;
    let p = asker(c, &amy);
    let before = figures_of(c, &p, "period=month", now).await;
    roll_at(c, now).await;
    assert!(stored(c, FIRST_HOME).await.0 >= 3, "the closed days stored");
    assert_same(&before, &figures_of(c, &p, "period=month", now).await);
    // What the month's balance reads, with the running day's hours alone
    // and with the whole month.
    let plan = {
        let m = lock(&c.model);
        let s = Setup::of(&m, &p, None);
        super::super::balance::plan(&m, &p, s.counted(), false)
    };
    let month = periods::holding(&tz, periods::Kind::Month, now);
    let shared = c.history.clone();
    let steps_of = |spans: Vec<(i64, i64)>| {
        let (plan, tz, shared) = (plan.clone(), tz.clone(), shared.clone());
        let span = (month.from, month.to);
        async move {
            c.db.call(move |dbs| {
                let r = super::super::balance::read(dbs, &shared, &plan, &tz, span, &spans, now)?;
                Ok(r.steps
                    .iter()
                    .flat_map(|(_, list)| list.iter().map(|(hour, _)| *hour))
                    .collect::<Vec<i64>>())
            })
            .await
            .unwrap()
        }
    };
    let running = steps_of(vec![(today, running_end)]).await;
    assert!(!running.is_empty(), "the running day's steps");
    assert!(
        running.iter().all(|h| *h >= today && *h < running_end),
        "{running:?}"
    );
    let whole = steps_of(vec![(month.from, month.to)]).await;
    assert!(
        whole.iter().any(|h| *h < today),
        "the kept days' steps when asked"
    );
    assert!(
        whole.iter().all(|h| *h < running_end),
        "none ahead of now: {whole:?}"
    );
}

/// A part counted for an answer, by its device's id and its value.
fn counted_as(device: &str, value: Option<i64>) -> Counted {
    Counted {
        device: device.into(),
        part: "main".into(),
        value,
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

/// A closed day is kept by the places of the parts counted, no name: each
/// part's figures and its flags, the balance's figures of each part; a part
/// not counted here, or counted by another value, is left out; the home's
/// figures are summed over its hours, and the low-carbon sums give back
/// their kind and source.
#[test]
fn a_closed_day_is_kept_by_the_places_of_its_parts() {
    let counted = [
        counted_as("b", Some(2)),
        counted_as("a", Some(1)),
        counted_as("c", None),
    ];
    let part = |device: &str, value: i64, wh: f64, flags: Vec<(String, u32)>| PartDay {
        device: device.into(),
        part: "main".into(),
        value,
        role: "consumer".into(),
        measured_wh: wh,
        cost: Some(wh / 10.0),
        hours: 3,
        flags,
        ..PartDay::default()
    };
    let paid = |device: &str, wh: f64| super::super::balance::PartPaid {
        device: device.into(),
        part: "main".into(),
        wh,
        sun_wh: wh / 2.0,
        cost: wh / 100.0,
        grid_cost: wh / 50.0,
        co2_g: 1.0,
    };
    let doc = DayDoc {
        format: DAY_FORMAT,
        parts: vec![
            part("a", 1, 10.0, vec![("gap".into(), 2)]),
            part("b", 7, 20.0, Vec::new()),
            part("c", 0, 30.0, Vec::new()),
            part("z", 4, 40.0, Vec::new()),
        ],
        home_hours: vec![
            HourDay {
                home_wh: 5.0,
                cost: Some(1.0),
                drawn_wh: Some(4.0),
                ..HourDay::default()
            },
            HourDay {
                home_wh: 6.0,
                netted: true,
                ..HourDay::default()
            },
        ],
        low_carbon: vec![LowDay {
            kind: "renewable".into(),
            source: "d_mix".into(),
            covered_wh: 4.0,
            low_wh: 1.0,
            missing: 1,
        }],
        balance: Some(super::super::balance::DayBalance {
            parts: vec![paid("c", 30.0), paid("a", 10.0), paid("z", 40.0)],
            ..Default::default()
        }),
        ..DayDoc::default()
    };
    let mut sum = Sum::of(counted.iter(), 2);
    sum.add(doc.clone(), 1);
    assert!(!sum.holds(0) && sum.holds(1));
    let d = sum.day(1).unwrap();
    // "a" is at place 1, "c" (no value of its own: kept by its names) at
    // 2; "b" was counted by another value, "z" is not counted here.
    assert!(d.part(0).is_none());
    assert_eq!(
        d.part(1).map(|f| (f.measured, f.cost, f.hours)),
        Some((10.0, 1.0, 3))
    );
    assert_eq!(d.part(2).map(|f| f.measured), Some(30.0));
    assert_eq!(d.flags(1), &[("gap".to_owned(), 2)]);
    assert!(d.flags(2).is_empty());
    assert_eq!(d.paid(1).map(|p| (p.wh, p.sun_wh)), Some((10.0, 5.0)));
    assert_eq!(d.paid(2).map(|p| p.cost), Some(0.3));
    assert!(d.paid(0).is_none());
    assert!(
        d.balance.as_ref().is_some_and(|b| b.parts.is_empty()),
        "no name kept"
    );
    assert_eq!(
        (d.home.used, d.home.drawn, d.home.cost, d.home.netted),
        (11.0, 10.0, 1.0, true)
    );
    let low: Vec<LowDay> = sum.low_of(d).collect();
    assert_eq!(low, doc.low_carbon);
    // A day added once; a day with a meter replaced in it is not.
    sum.add(DayDoc::default(), 1);
    assert_eq!(sum.day(1).and_then(|d| d.part(1)).map(|f| f.measured), Some(10.0));
    let mut replaced = doc;
    replaced.parts[0].flags.push(("replaced".into(), 1));
    sum.add(replaced, 0);
    assert!(!sum.holds(0));
}

/// A year from the day summaries equals the same year from the hourly
/// rows, field by field, by day, by month and against the year before: with
/// the grid, the sun, a battery with its capacity, a car's charger, the
/// grid's carbon intensity, a price, and a constant estimate (no value of
/// its own: kept by its names). The year reads the summaries alone: the
/// documents taken away after the rollup, it answers the same.
#[tokio::test]
async fn a_year_from_summaries_equals_a_year_from_hourly_rows() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home(c).await;
    c.module_devices(MODULE, vec![device("router", "router", &["onoff"])], true);
    let router = id_of(c, "router");
    set_part(
        c,
        &router,
        PartOverride {
            estimate: Some(Estimate {
                watts: 7.0,
                off_watts: None,
                constant: true,
            }),
            ..PartOverride::default()
        },
    );
    let now = at(NOW);
    if let Some(d) = lock(&c.model).devices.get_mut(&router) {
        d.added = now - 30 * DAY;
    }
    let amy = asker(c, &pa);
    let qs = [
        "period=year",
        "period=year&group=month",
        "period=year&compare=last_year",
        "period=month&compare=previous",
    ];
    let mut before = Vec::new();
    for q in qs {
        before.push(figures_of(c, &amy, q, now).await);
    }
    assert!(
        before[0]["parts"].as_array().is_some_and(|l| l
            .iter()
            .any(|p| p["device"] == router.as_str() && p["constant"] == true)),
        "{}",
        before[0]
    );
    roll_at(c, now).await;
    let n: i64 =
        c.db.call(|dbs| {
            let n = dbs
                .stats
                .query_row("SELECT count(*) FROM energy_sum", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            dbs.stats
                .execute("DELETE FROM energy_day", [])
                .map_err(|e| e.to_string())?;
            Ok(n)
        })
        .await
        .unwrap();
    assert!(n >= 10, "{n} summaries");
    for (q, b) in qs.iter().zip(&before) {
        let a = figures_of(c, &amy, q, now).await;
        let mut out = Vec::new();
        same(b, &a, "", &mut out);
        assert!(
            out.is_empty(),
            "{q}: {}",
            out.join(
                "
"
            )
        );
    }
}

/// A home's days kept at another format, or kept without their summary
/// (documents of an older program), are made again, every day of the home,
/// each with its summary of this format; the answers stay the same.
#[tokio::test]
async fn days_of_another_format_are_made_again_with_their_summaries() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home(c).await;
    let amy = asker(c, &pa);
    let now = at(NOW);
    roll_at(c, now).await;
    let a = figures_of(c, &amy, "period=month", now).await;
    let count = async |sql: &'static str| -> i64 {
        c.db.call(move |dbs| {
            dbs.stats
                .query_row(sql, [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    };
    let days = count("SELECT count(*) FROM energy_day").await;
    let current = format!("SELECT count(*) FROM energy_sum WHERE format = {DAY_FORMAT}");
    let current: &'static str = Box::leak(current.into_boxed_str());
    assert!(days >= 10 && count(current).await == days, "{days} days");
    for step in [
        // Summaries of another format.
        "UPDATE energy_sum SET format = format - 1",
        // Documents of an older program, with no summary beside them.
        "DELETE FROM energy_sum",
    ] {
        c.db.call(move |dbs| dbs.stats.execute(step, []).map_err(|e| e.to_string()))
            .await
            .unwrap();
        assert_eq!(count(current).await, 0, "{step}");
        // Meanwhile the days are worked out from the hourly rows.
        let b = figures_of(c, &amy, "period=month", now).await;
        assert_same(&a, &b);
        roll_at(c, now).await;
        assert_eq!(count(current).await, days, "{step}: every day made again");
        assert_eq!(stored(c, FIRST_HOME).await, (days, None), "{step}");
        let b = figures_of(c, &amy, "period=month", now).await;
        assert_same(&a, &b);
    }
}

/// What a usual and the headline read of a span (energy.rs, `span_figures`)
/// is what `GET /energy` answers for that span alone, spans of several days
/// read at once: whole days, a day to an hour, the hour cut, the balance
/// pricing the parts; before the rollup and after it, the mix carried from
/// the day before's summary.
#[tokio::test]
async fn span_figures_are_each_spans_answer() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home(c).await;
    let amy = asker(c, &pa);
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let day = tz.local_day(at(NOW)) - 1;
    let midnight = |d: i64| periods::midnight(&tz, d);
    let spans = [
        (midnight(day), midnight(day) + 14 * HOUR),
        (midnight(day) + 14 * HOUR, midnight(day) + 15 * HOUR),
        (midnight(day - 1), midnight(day)),
        (midnight(day - 7), midnight(day - 7) + 9 * HOUR),
        (midnight(day - 7) + 9 * HOUR, midnight(day - 7) + 10 * HOUR),
    ];
    for round in ["from the rows", "after the rollup"] {
        let got = super::super::span_figures(c, &amy, &spans, now_ms())
            .await
            .map_err(|e| e.message)
            .unwrap();
        assert_eq!(got.len(), spans.len());
        for (s, g) in spans.iter().zip(&got) {
            let q = format!(
                "from={}&to={}",
                homesm_base::time::format_rfc3339(s.0),
                homesm_base::time::format_rfc3339(s.1)
            );
            let v = figures_of(c, &amy, &q, now_ms()).await;
            assert_eq!(*g, super::super::SpanFigures::of(&v), "{round}, {q}: {v}");
        }
        assert!(
            got[0].parts.iter().any(|p| p.cost.is_some_and(|c| c > 0.0)) && got[0].energy_cost.is_some(),
            "{got:?}"
        );
        roll_at(c, at(NOW)).await;
    }
}

/// Each span of closed local day `back` days before [`NOW`] from its first
/// hour, and each of its hours alone, worked out by `span_figures` at
/// `now`, against the same from the day's hours (energy/usual_days.rs): to
/// the last bit, a span's every figure, an hour's the home's (its parts the
/// usual does not read).
async fn hours_give_each_span(c: &Arc<Core>, p: &Principal, back: &[i64], now: i64) {
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    for b in back {
        let d = tz.local_day(at(NOW)) - b;
        let (first, end) = (
            super::super::first_hour(periods::midnight(&tz, d)),
            super::super::first_hour(periods::midnight(&tz, d + 1)),
        );
        let hours = super::super::day_hours(c, p, &[(first, end)], now)
            .await
            .map_err(|e| e.message)
            .unwrap()
            .and_then(|mut x| x.pop())
            .unwrap();
        let n = (end - first) / HOUR;
        let mut spans: Vec<(i64, i64)> = (1..=n).map(|k| (first, first + k * HOUR)).collect();
        spans.extend((1..n).map(|k| (first + k * HOUR, first + (k + 1) * HOUR)));
        let got = super::super::span_figures(c, p, &spans, now)
            .await
            .map_err(|e| e.message)
            .unwrap();
        let mut priced = 0;
        for (s, g) in spans.iter().zip(&got) {
            if s.0 == first {
                assert_eq!(hours.upto(s.1), *g, "day {d}, to {}", format_rfc3339(s.1));
            }
            if s.1 - s.0 == HOUR {
                let x = hours.hour(s.0);
                assert_eq!(
                    (x.measured_wh, x.estimated_wh, x.energy_cost, &x.currency),
                    (g.measured_wh, g.estimated_wh, g.energy_cost, &g.currency),
                    "day {d}, the hour {}",
                    format_rfc3339(s.0)
                );
            }
            priced += usize::from(g.parts.iter().any(|x| x.cost.is_some_and(|c| c > 0.0)));
        }
        assert!(priced > 0, "day {d}: parts priced");
    }
}

/// What each hour of a closed day adds (energy/usual_days.rs, `DayHours`)
/// gives each span of the day from its first hour, and the home's figures
/// of each of its hours alone, to the last bit as `GET /energy` answers
/// that span alone: the battery home, whose balance prices its parts, from
/// the rows and after the rollup (the mix carried from the day before's
/// summary); and plugs as a grid, the sun, a battery, a charger and a
/// fridge with 5-minute rows and a price device's quarter hours, while
/// those rows are kept (the quarter-hour pricing, the balance's 5-minute
/// steps) and after.
#[tokio::test]
async fn a_closed_days_hours_give_each_of_its_spans() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home(c).await;
    let amy = asker(c, &pa);
    hours_give_each_span(c, &amy, &[1, 2, 7], at(NOW)).await;
    roll_at(c, at(NOW)).await;
    hours_give_each_span(c, &amy, &[1, 2, 7], at(NOW)).await;

    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let list: Vec<proto::Device> = (0..5)
        .map(|i| {
            device(
                &format!("m{i}"),
                "plug",
                &["onoff", "power_measurement", "energy_meter"],
            )
        })
        .chain(std::iter::once(
            proto::Device::new(
                "prices",
                vec![Identifier::new("zigbee_ieee", "prices")],
                Availability::Online,
                vec![Part::new(
                    "now",
                    vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
                )],
            )
            .kind("power_grid")
            .model("Test"),
        ))
        .collect();
    c.module_devices(MODULE, list, true);
    for (i, r) in [
        (0, Role::Grid),
        (1, Role::Solar),
        (2, Role::Battery),
        (3, Role::Charger),
    ] {
        set_energy(c, &id_of(c, &format!("m{i}")), "main", role(r));
    }
    let prices = id_of(c, "prices");
    let meters: Vec<i64> = (0..5)
        .map(|i| value_of(c, &id_of(c, &format!("m{i}")), "energy_meter", "imported"))
        .collect();
    let price_now = lock(&c.model)
        .value_id(&(
            prices.clone(),
            "now".to_owned(),
            "electricity_price".to_owned(),
            "price".to_owned(),
        ))
        .0;
    let now = at(NOW);
    let to = now - now.rem_euclid(HOUR);
    let from = to - 12 * DAY;
    let kept = history::five_min_kept_from(now);
    c.db.call(move |dbs| {
        let mut t = from;
        while t < to {
            let q = |i: i64| 0.1 + 0.05 * ((t / HOUR + i) % 4) as f64;
            let hour = |v: i64, mean: Option<f64>, sum: Option<f64>, last: f64| {
                dbs.stats
                    .execute(
                        &format!(
                            "INSERT INTO stat_hour (d, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 12)",
                            crate::db::HOUR_BUCKET
                        ),
                        params![v, t, mean, sum, last],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };
            let five = |v: i64, start: i64, mean: Option<f64>, sum: Option<f64>, last: f64| {
                dbs.stats
                    .execute(
                        &format!(
                            "INSERT INTO stat_5min (q, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 1)",
                            crate::db::FIVE_BUCKET
                        ),
                        params![v, start, mean, sum, last],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };
            hour(price_now, Some((q(0) + q(1) + q(2) + q(3)) / 4.0), None, q(3))?;
            for (k, v) in meters.iter().enumerate() {
                let steps: Vec<f64> = (0..12)
                    .map(|s| if (s + k as i64 + t / HOUR) % 12 < 3 { 31.0 + k as f64 } else { 3.0 })
                    .collect();
                hour(*v, None, Some(steps.iter().sum()), 0.0)?;
                if t >= kept {
                    for (s, wh) in steps.iter().enumerate() {
                        five(*v, t + s as i64 * 5 * MINUTE, None, Some(*wh), 0.0)?;
                    }
                }
            }
            if t >= kept {
                for i in 0..4 {
                    five(price_now, t + i * QUARTER, Some(q(i)), None, q(i))?;
                }
            }
            t += HOUR;
        }
        Ok(())
    })
    .await
    .unwrap();
    lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::device(&prices, 0.2, "EUR", Some(0.5))));
    let amy = asker(c, &pa);
    hours_give_each_span(c, &amy, &[1, 2, 7], now).await;
    hours_give_each_span(c, &amy, &[7, 11], now + 11 * DAY).await;
}

// ------------------------------------------------------------------ round B: month summaries

/// How many month summaries the first home has.
async fn months_kept(c: &Arc<Core>) -> i64 {
    c.db.call(|dbs| {
        dbs.stats
            .query_row(
                "SELECT count(*) FROM energy_month WHERE home = ?1",
                [FIRST_HOME],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

/// The answer to `q` from the month summaries, and from the days alone
/// (the month summaries taken away for it, then put back).
async fn months_and_days(c: &Arc<Core>, p: &Principal, q: &str, now: i64) -> (Json, Json) {
    let a = figures_of(c, p, q, now).await;
    let run = async |sql: &'static str| {
        c.db.call(move |dbs| dbs.stats.execute_batch(sql).map_err(|e| e.to_string()))
            .await
            .unwrap()
    };
    run("CREATE TEMP TABLE kept_months AS SELECT * FROM energy_month; DELETE FROM energy_month;").await;
    let b = figures_of(c, p, q, now).await;
    run("INSERT INTO energy_month SELECT * FROM kept_months; DROP TABLE kept_months;").await;
    (a, b)
}

/// Sets a capacity fee on `basis` on each electricity tariff of the first
/// home.
fn with_capacity_fee(c: &Core, basis: tariffs::Basis) {
    let mut m = lock(&c.model);
    let Some((t, _)) = m.tariffs.of(FIRST_HOME) else {
        panic!("the home's tariffs")
    };
    let mut t = (*t).clone();
    for x in t
        .media
        .get_mut(tariffs::ELECTRICITY)
        .map(|m| m.tariffs.iter_mut())
        .into_iter()
        .flatten()
    {
        x.capacity_fee = Some(tariffs::CapacityFee {
            charge: tariffs::CapacityCharge::PerKw(4.2),
            basis,
            per: None,
            min_kw: None,
        });
    }
    m.tariffs.set(FIRST_HOME, Some(t));
}

/// A period by month reads its whole closed months from their summaries:
/// the answer is the one summed from their days, to the byte, and the one
/// from the hourly rows within rounding; with the balance (the sun, a
/// battery with its capacity, a car, the carbon intensity, the parts at
/// what the home paid), for the administrator and for someone who sees the
/// fridge alone, with the year before compared, and with a capacity fee on
/// each basis. The months are read, not their days: a whole month's day
/// summaries and its fridge's hourly rows taken away, it answers the same.
#[tokio::test]
async fn a_period_by_month_from_month_summaries_equals_its_days() {
    let h = home().await;
    let c = &h.core;
    let pa = battery_home_over(c, 110).await;
    let now = at(NOW);
    // The grid's 5-minute rows of a few days of September and October: their
    // quarter hours drawn, for the fee's quarter-hour bases.
    let mains = value_of(c, &id_of(c, "mains"), "energy_meter", "imported");
    let mut fives = Vec::new();
    for (m, d) in [(9, 10), (9, 11), (10, 5), (10, 6)] {
        let start = parse_rfc3339(&format!("2026-{m:02}-{d:02}T00:00:00Z")).unwrap();
        for s in 0..288 {
            let wh = if (s + d) % 17 == 0 { 40.0 + d as f64 } else { 5.0 };
            fives.push((mains, start + s * 5 * MINUTE, wh));
        }
    }
    fives_in(c, fives).await;
    let amy = asker(c, &pa);
    let fridge = id_of(c, "fridge");
    let pf = seer(c, "fred", &[&fridge]).await;
    let fred = pf;
    let qs = [
        "period=year&group=month",
        "period=year&group=month&compare=last_year",
        "period=year",
    ];
    let mut by_hours = Vec::new();
    for q in qs {
        by_hours.push(figures_of(c, &amy, q, now).await);
    }
    roll_at(c, now).await;
    // August is cut by the first statistics: September and October.
    assert_eq!(months_kept(c).await, 2);
    for (q, hours) in qs.iter().zip(&by_hours) {
        for p in [&amy, &fred] {
            let (months, days) = months_and_days(c, p, q, now).await;
            assert_eq!(months, days, "{q}");
        }
        let (months, _) = months_and_days(c, &amy, q, now).await;
        let mut out = Vec::new();
        same(hours, &months, "", &mut out);
        assert!(out.is_empty(), "{q}: {}", out.join("\n"));
    }
    let by_month = figures_of(c, &amy, qs[0], now).await;
    assert!(
        by_month.get("battery").is_some() && by_month.get("co2").is_some(),
        "{by_month}"
    );
    for basis in [
        tariffs::Basis::Top3HoursMonth,
        tariffs::Basis::TopQuarterHourMonth,
        tariffs::Basis::Mean12MonthlyPeaks,
    ] {
        with_capacity_fee(c, basis);
        let (months, days) = months_and_days(c, &amy, qs[0], now).await;
        assert!(
            months["capacity"]["fee"].as_f64().unwrap_or_default() > 0.0,
            "{basis:?}: {months}"
        );
        assert_eq!(months, days, "{basis:?}");
        let fee = |v: &Json, k: usize| v["months"][k]["capacity_fee"].as_f64().unwrap_or_default();
        assert!(
            fee(&months, 8) > 0.0 && fee(&months, 9) > 0.0,
            "{basis:?}: {months}"
        );
        let one = "period=month&at=2026-10-15T13:00:00Z&group=month";
        let (months, days) = months_and_days(c, &amy, one, now).await;
        assert_eq!(months["capacity"], days["capacity"], "{basis:?}");
    }
    // October's days and its fridge's hours taken away: its summary answers.
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let (first, last) = (days_from_civil(2026, 10, 1), days_from_civil(2026, 10, 31));
    let (a, z) = (periods::midnight(&tz, first), periods::midnight(&tz, last + 1));
    let fridge_v = value_of(c, &fridge, "energy_meter", "imported");
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "DELETE FROM energy_sum WHERE day >= ?1 AND day <= ?2",
                params![first, last],
            )
            .map_err(|e| e.to_string())?;
        dbs.stats
            .execute(
                "DELETE FROM stat_hour WHERE value_id = ?1 AND start >= ?2 AND start < ?3",
                params![fridge_v, a, z],
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    with_capacity_fee(c, tariffs::Basis::Top3HoursMonth);
    let again = figures_of(c, &amy, qs[0], now).await;
    let (months, _) = months_and_days(c, &amy, qs[0], now).await;
    assert_eq!(again, months);
    let october = |v: &Json| -> Json {
        let mut m = v["months"]
            .as_array()
            .and_then(|l| l.iter().find(|m| m["start"] == json!(format_rfc3339(a))))
            .cloned()
            .unwrap_or_default();
        if let Some(m) = m.as_object_mut() {
            m.remove("capacity_fee");
        }
        m
    };
    assert!(
        october(&again)["measured_wh"].as_f64().unwrap_or_default() > 0.0,
        "{again}"
    );
    assert_eq!(october(&again), october(&by_month));
}

/// A month's summary is never older than its days: a day of it made again,
/// a tariff from a day within it, a time zone changed and a home's
/// move-out each take it away in the call that changes its days, so that
/// meanwhile the month is summed from its days (and the hourly rows of the
/// days marked); the rollup sums it again once its days are made, and the
/// answers by month equal those from its days.
#[tokio::test]
async fn a_month_summary_goes_with_any_change_of_its_days() {
    let h = home().await;
    let c = &h.core;
    let pa = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &pa);
    let amy = asker(c, &pa);
    let now = at(NOW);
    year_home(c, now, now - 150 * DAY).await;
    let q = "period=year&group=month";
    roll_at(c, now).await;
    let all = months_kept(c).await;
    assert_eq!(all, 11, "December to October");
    let first = figures_of(c, &amy, q, now).await;
    let check = async || {
        let (months, days) = months_and_days(c, &amy, q, now).await;
        assert_eq!(months, days);
        months
    };
    // A day in the middle of June made again: June's summary and those
    // after it go with the mark, and come back with the days.
    let june = days_from_civil(2026, 6, 15);
    redo(c, FIRST_HOME, june).await;
    assert_eq!(months_kept(c).await, 6, "December to May");
    assert_eq!(check().await, first);
    roll_at(c, now).await;
    assert_eq!(months_kept(c).await, all);
    assert_eq!(check().await, first);
    // A tariff from the 10th of September: September's on go.
    let t = tariffs::answer(&lock(&c.model), FIRST_HOME);
    let mut list = t["media"]["electricity"]["tariffs"].as_array().cloned().unwrap();
    let from = days_from_civil(2026, 9, 10);
    list.push(json!({ "valid_from": super::super::profile::day_text(from), "price": { "kind": "fixed", "per_unit": 0.4 } }));
    let body = json!({ "currency": "EUR", "media": { "electricity": { "tariffs": list } } });
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PUT",
        "/energy/tariffs",
        Some(body),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(months_kept(c).await, 9, "December to August");
    let meanwhile = check().await;
    assert_ne!(meanwhile, first, "the new price counts");
    roll_at(c, now).await;
    assert_eq!(months_kept(c).await, all);
    // From the summaries now, the marked days from their hourly rows before.
    assert_same(&check().await, &meanwhile);
    // The time zone: every month goes, and comes back by the new zone's days.
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "time_zone": "America/New_York" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(months_kept(c).await, 0);
    check().await;
    roll_at(c, now).await;
    assert!(months_kept(c).await >= 11);
    check().await;
    // A move-out: with its days.
    crate::building::moves::delete_history(c, FIRST_HOME, &[], &[])
        .await
        .unwrap();
    assert_eq!(months_kept(c).await, 0);
}

// ------------------------------------------------------------------ the running day's closed hours kept

use crate::energy::closed;

/// Writes a home of four meters (a grid, the sun, a battery and a plug) and
/// a price device whose price moves every quarter hour, with hourly rows
/// from `from` to before `to` and 5-minute rows from `fives_from`: the
/// running day priced by quarter hours and balanced by 5-minute steps.
/// Answers the meters' values and the price's.
async fn running_home(c: &Arc<Core>, from: i64, fives_from: i64, to: i64) -> (Vec<i64>, i64) {
    let mut list: Vec<proto::Device> = (0..4)
        .map(|i| {
            device(
                &format!("m{i:02}"),
                "plug",
                &["onoff", "power_measurement", "energy_meter"],
            )
        })
        .collect();
    list.push(
        proto::Device::new(
            "prices",
            vec![Identifier::new("zigbee_ieee", "prices")],
            Availability::Online,
            vec![Part::new(
                "now",
                vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
            )],
        )
        .kind("power_grid")
        .model("Test"),
    );
    c.module_devices(MODULE, list, true);
    for (i, r) in [(0, Role::Grid), (1, Role::Solar), (2, Role::Battery)] {
        set_energy(c, &id_of(c, &format!("m{i:02}")), "main", role(r));
    }
    let prices = id_of(c, "prices");
    let meters: Vec<i64> = (0..4)
        .map(|i| value_of(c, &id_of(c, &format!("m{i:02}")), "energy_meter", "imported"))
        .collect();
    let key = (
        prices.clone(),
        "now".to_owned(),
        "electricity_price".to_owned(),
        "price".to_owned(),
    );
    let price = lock(&c.model).value_id(&key).0;
    let m2 = meters.clone();
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut hour = tx
                .prepare(&format!(
                    "INSERT INTO stat_hour (d, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 12)",
                    crate::db::HOUR_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            let mut five = tx
                .prepare(&format!(
                    "INSERT INTO stat_5min (q, value_id, start, mean, sum, last, n) VALUES (?2 / {}, ?1, ?2, ?3, ?4, ?5, 1)",
                    crate::db::FIVE_BUCKET
                ))
                .map_err(|e| e.to_string())?;
            let mut t = from;
            while t < to {
                let q = |i: i64| 0.1 + 0.05 * ((t / HOUR + i) % 4) as f64;
                hour.execute(params![price, t, (q(0) + q(1) + q(2) + q(3)) / 4.0, None::<f64>, q(3)])
                    .map_err(|e| e.to_string())?;
                for (k, v) in m2.iter().enumerate() {
                    let wh = |s: i64| if (s + k as i64 + t / HOUR) % 12 < 3 { 30.0 } else { 3.0 + k as f64 };
                    hour.execute(params![v, t, None::<f64>, (0..12).map(wh).sum::<f64>(), 0.0])
                        .map_err(|e| e.to_string())?;
                    if t >= fives_from {
                        for s in 0..12 {
                            five.execute(params![v, t + s * 5 * MINUTE, None::<f64>, wh(s), 0.0])
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                if t >= fives_from {
                    for i in 0..4 {
                        five.execute(params![price, t + i * QUARTER, q(i), None::<f64>, q(i)])
                            .map_err(|e| e.to_string())?;
                    }
                }
                t += HOUR;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::device(&prices, 0.2, "EUR", Some(0.5))));
    (meters, price)
}

/// The running day's closed hours kept in memory (energy/closed.rs) never
/// go stale: after each change that could make them so (the hour turning,
/// a tariff, an estimate and a role changed, the time zone, the day
/// turning, a closed hour of today written again, a move-out), the answer
/// with what was kept is byte for byte the one worked out from the rows
/// alone, by day and by month; and what is kept grows hour by hour.
#[tokio::test]
async fn the_running_day_s_kept_hours_answer_as_its_rows() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let now = at(NOW);
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let today = tz.local_day(now);
    let midnight = periods::midnight(&tz, today);
    let (from, fives_from) = (
        periods::midnight(&tz, today - 3),
        periods::midnight(&tz, today - 1),
    );
    let to = periods::midnight(&tz, today + 1) + 12 * HOUR;
    let (meters, price) = running_home(c, from, fives_from, to).await;
    let p = asker(c, &amy);
    roll_at(c, now).await;
    // The answer with what was kept, then with nothing kept: the same.
    let same = async |now: i64, what: &str| {
        for q in ["period=day", "period=month"] {
            let kept = figures_of(c, &p, q, now).await;
            lock(&c.history).closed.clear();
            let rows = figures_of(c, &p, q, now).await;
            assert_eq!(kept.to_string(), rows.to_string(), "{what}, {q}");
            assert!(
                kept["quarter_priced_hours"].as_i64().unwrap_or_default() > 0,
                "{what}: {kept}"
            );
        }
    };
    let held = |v: i64, kind: closed::Kind| lock(&c.history).closed.held_hours(v, kind);
    let closed_hours = |now: i64| usize::try_from((now - now.rem_euclid(HOUR) - midnight) / HOUR).unwrap();
    figures_of(c, &p, "period=day", now).await;
    assert_eq!(held(meters[3], closed::Kind::Energy), closed_hours(now));
    assert_eq!(held(meters[0], closed::Kind::Steps), closed_hours(now));
    assert_eq!(held(price, closed::Kind::Means), closed_hours(now));
    same(now, "the hours kept").await;
    // An hour later: one more hour kept, read alone.
    figures_of(c, &p, "period=day", now).await;
    let later = now + HOUR;
    same(later, "an hour later").await;
    assert_eq!(held(meters[3], closed::Kind::Energy), closed_hours(later));
    // A tariff from today on.
    figures_of(c, &p, "period=day", later).await;
    {
        let mut m = lock(&c.model);
        let Some((t, _)) = m.tariffs.of(FIRST_HOME) else {
            panic!("the tariffs")
        };
        let mut t = (*t).clone();
        let list = &mut t.media.get_mut(tariffs::ELECTRICITY).unwrap().tariffs;
        let mut x = list[0].clone();
        x.valid_from = Some(today);
        if let tariffs::Price::Device { factor, .. } = &mut x.price {
            *factor = 1.5;
        }
        list.push(x);
        m.tariffs.set(FIRST_HOME, Some(t));
    }
    redo(c, FIRST_HOME, today).await;
    same(later, "a tariff from today").await;
    // A role and an estimate.
    figures_of(c, &p, "period=day", later).await;
    set_energy(c, &id_of(c, "m02"), "main", role(Role::Consumer));
    same(later, "a role").await;
    figures_of(c, &p, "period=day", later).await;
    set_part(
        c,
        &id_of(c, "m03"),
        PartOverride {
            estimate: Some(Estimate {
                watts: 60.0,
                off_watts: None,
                constant: false,
            }),
            ..PartOverride::default()
        },
    );
    redo(c, FIRST_HOME, i64::MIN).await;
    same(later, "an estimate").await;
    // A closed hour of today written again through the history: its hour
    // and those after it are no longer kept.
    figures_of(c, &p, "period=day", later).await;
    let before = held(price, closed::Kind::Means);
    let reading = |x: f64, t: i64| {
        Reading::new("prices", "now", "electricity_price", "price", Data::Number(x))
            .at(t)
            .quality(Quality::Fresh)
    };
    let again = midnight + 2 * HOUR + 10 * MINUTE;
    c.module_readings(MODULE, vec![reading(0.9, again)]);
    c.module_readings(MODULE, vec![reading(0.9, again + 20 * MINUTE)]);
    c.flush(false).await;
    let until = lock(&c.history).closed.held_until(price, closed::Kind::Means);
    assert!(
        until.is_some_and(|t| t <= again - again.rem_euclid(HOUR)),
        "{until:?}"
    );
    assert!(held(price, closed::Kind::Means) < before);
    same(later, "a closed hour written again").await;
    // The time zone: the day's hours begin elsewhere.
    figures_of(c, &p, "period=day", later).await;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "PATCH",
        "/system",
        Some(json!({ "time_zone": "America/New_York" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    roll_at(c, later).await;
    same(later, "another time zone").await;
    // The day turns.
    figures_of(c, &p, "period=day", later).await;
    let tz = lock(&c.model).tz_of(FIRST_HOME).clone();
    let next = periods::midnight(&tz, tz.local_day(later) + 1) + 90 * MINUTE;
    roll_at(c, next).await;
    same(next, "the next day").await;
    // A move-out deletes the values' rows and what was kept of them.
    figures_of(c, &p, "period=day", next).await;
    assert!(held(meters[3], closed::Kind::Energy) > 0);
    let values: Vec<i64> = meters.iter().copied().chain([price]).collect();
    crate::building::moves::delete_history(c, FIRST_HOME, &[], &values)
        .await
        .unwrap();
    for v in &values {
        for kind in [closed::Kind::Energy, closed::Kind::Means, closed::Kind::Steps] {
            assert_eq!(held(*v, kind), 0);
        }
    }
}

/// A file whose reader takes nothing for its time breaks off, and nothing
/// waits for that reader any more; one read slowly, a piece now and then, is
/// whole.
#[tokio::test]
async fn an_export_ends_when_its_reader_takes_nothing() {
    use futures_util::StreamExt;
    let h = home().await;
    let c = &h.core;
    let pa = battery_home_over(c, 60).await;
    let amy = asker(c, &pa);
    let now = at(NOW);
    let stuck = std::time::Duration::from_millis(400);
    let body = async || {
        let q = query(&format!(
            "from={}&to={}",
            format_rfc3339(now - 60 * DAY),
            format_rfc3339(now)
        ));
        super::super::export::export_at(c.clone(), amy.clone(), q, now, stuck)
            .await
            .map_err(|e| e.message)
            .unwrap()
            .into_body()
            .into_data_stream()
    };
    // Read slowly, for longer altogether than one pause may be.
    let mut whole = body().await;
    let mut pieces = 0;
    while let Some(piece) = whole.next().await {
        assert!(!piece.unwrap().is_empty());
        pieces += 1;
        tokio::time::sleep(stuck / 4).await;
    }
    assert!(pieces > 6, "{pieces}");
    // Not read at all for four times as long: what waited is there, then why it ends.
    let mut left = body().await;
    tokio::time::sleep(stuck * 4).await;
    let mut got = Vec::new();
    while let Some(piece) = left.next().await {
        got.push(piece.is_ok());
    }
    assert_eq!(got, [true, true, false]);
}
