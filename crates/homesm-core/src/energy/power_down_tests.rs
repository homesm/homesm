//! The power-down hour against a core of its own, in the home's time zone
//! (Europe/London), from rows written into `stats.db`: the baseline as
//! the median of the same window on the latest 10 days of its type, days
//! away, with no readings and of the other type left out, not known with
//! fewer than 3 and when it will be, and a window across a clock change
//! (read from hourly rows, as days older than the 5-minute rows are); set
//! from the API on the real clock (its days read from 5-minute rows),
//! refused a second time, called off, who may set one, a Young one who may
//! not and may join; the result (a saving with its money, a rise, about the
//! same), kept, listed and gone after 13 months; the stars of a saving for
//! each child who took part, through the hunt's path; and who is told, in
//! each language.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_rules::HomeMode;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::power_down::{self, Baseline, Hour};
use super::power_down_words as words;
use super::usual_tests::{at, close, hm, meters, mode_at, priced_home, tz};
use crate::api::tests::{Answer, As, Home, call, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};
use homesm_words::LANGUAGES;

fn fits(v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::tests::conforms(
        &root["components"]["schemas"]["EnergyPowerDown"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

async fn req(c: &Arc<Core>, s: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    call(c, As::Cookie(s), Some("127.0.0.1"), method, path, body, &[]).await
}

/// `GET /energy/power-down` as a session reads it, as it fits the contract.
async fn read(c: &Arc<Core>, s: &str) -> Json {
    let r = req(c, s, "GET", "/energy/power-down", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits(&r.json);
    r.json
}

/// A meter's energy in a window: in 5-minute rows where they are kept, each
/// slot its share, else in hourly rows, each hour the window's share in it.
async fn rows_in(c: &Arc<Core>, value: i64, (a, b): (i64, i64), wh: f64) {
    let kept = crate::history::five_min_kept_from(now_ms());
    let mut rows: Vec<(&'static str, i64, f64)> = Vec::new();
    if a >= kept {
        let n = (b - a) / (5 * MINUTE);
        for k in 0..n {
            rows.push(("stat_5min", a + k * 5 * MINUTE, wh / n as f64));
        }
    } else {
        let mut h = a - a.rem_euclid(HOUR);
        while h < b {
            let inside = (h + HOUR).min(b) - h.max(a);
            rows.push(("stat_hour", h, wh * inside as f64 / (b - a) as f64));
            h += HOUR;
        }
    }
    put_rows(c, value, rows).await;
}

/// A meter's hourly rows of `wh` from `from` to `to`.
async fn hours_of(c: &Arc<Core>, value: i64, (from, to): (i64, i64), wh: f64) {
    let rows = (0..)
        .map(|k| from + k * HOUR)
        .take_while(|h| *h < to)
        .map(|h| ("stat_hour", h, wh))
        .collect();
    put_rows(c, value, rows).await;
}

async fn put_rows(c: &Arc<Core>, value: i64, rows: Vec<(&'static str, i64, f64)>) {
    c.db.call(move |dbs| {
        for (table, start, sum) in rows {
            // Each table's rows by their bucket first, as the stats keep them.
            let (bucket, size) = match table {
                "stat_5min" => ("q", crate::db::FIVE_BUCKET),
                _ => ("d", crate::db::HOUR_BUCKET),
            };
            dbs.stats
                .execute(
                    &format!(
                        "INSERT OR REPLACE INTO {table} ({bucket}, value_id, start, sum, last, n, flags) VALUES (?4, ?1, ?2, ?3, ?3, 1, 0)"
                    ),
                    params![value, start, sum, start.div_euclid(size)],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// The power-down hour's notifications of a person, their bodies.
fn notes_of(c: &Core, person: &str) -> Vec<Json> {
    lock(&c.notifications)
        .iter()
        .filter(|n| n.person == person && n.body["cause"]["id"] == json!(power_down::CAUSE_ID))
        .map(|n| n.body.clone())
        .collect()
}

/// A home for the hour: Amy (an administrator), Pat (a parent, German), Mia
/// (a Young one, Polish), Leo (a Young one, Italian), Gina (a guest)
/// and Vic (the inner circle), each with a session; a Family calendar,
/// which makes Pat a parent; the mains meter as the home's grid part, at
/// EUR 0.25 a kWh.
struct House {
    h: Home,
    amy: String,
    pat: String,
    mia: String,
    leo: String,
    gina: String,
    vic: String,
    /// The mains meter's device and the value of its energy.
    mains: (String, i64),
}

impl House {
    fn c(&self) -> &Arc<Core> {
        &self.h.core
    }
}

async fn house() -> House {
    let (h, a) = priced_home().await;
    let c = h.core.clone();
    let mains = meters(&c, &[("mains", "power_meter", &["energy_meter"])])[0].clone();
    let amy = session(&c, &a.person);
    let at = |home: Right| Rights {
        home,
        ..Rights::default()
    };
    person(&c, "pat", at(Right::Configure)).await;
    person(&c, "mia", Rights::default()).await;
    person(&c, "leo", Rights::default()).await;
    person(&c, "gina", at(Right::Control)).await;
    person(&c, "vic", at(Right::See)).await;
    crate::groups::settle(&c).await.unwrap();
    let r = req(
        &c,
        &amy,
        "PATCH",
        &format!("/devices/{}", mains.0),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req(&c, &amy, "POST", "/calendars", Some(json!({ "name": "Family" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(
        &c,
        &amy,
        "POST",
        "/people/groups",
        Some(json!({ "name": "Parents", "rights": { "home": "none" }, "role": "resident" })),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let parents = r.json["id"].as_str().unwrap().to_owned();
    for (who, groups) in [
        ("amy", json!(["g_hosts"])),
        ("pat", json!([parents])),
        ("mia", json!(["g_young_ones"])),
        ("leo", json!(["g_young_ones"])),
        ("gina", json!(["g_guests"])),
        ("vic", json!(["g_inner_circle"])),
    ] {
        let r = req(
            &c,
            &amy,
            "PATCH",
            &format!("/people/u_{who}"),
            Some(json!({ "groups": groups })),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    for (who, lang) in [("u_pat", "de"), ("u_mia", "pl"), ("u_leo", "it")] {
        lock(&c.model).people.get_mut(who).unwrap().region.language = Some(lang.into());
    }
    let [pat, mia, leo, gina, vic] = ["u_pat", "u_mia", "u_leo", "u_gina", "u_vic"].map(|p| session(&c, p));
    House {
        h,
        amy,
        pat,
        mia,
        leo,
        gina,
        vic,
        mains,
    }
}

/// A window on the real clock that `POST` takes: 18:00 to 19:00 on the
/// first weekday at least two days ahead.
fn coming_window(c: &Core) -> (i64, i64) {
    let tz = tz(c);
    let mut day = tz.local_day(now_ms()) + 2;
    while matches!(homesm_base::time::weekday(day), 0 | 6) {
        day += 1;
    }
    power_down::window_on(&tz, day, hm(18, 0), 60)
}

/// `wh` in the window of each day a window from `start` rests on now.
async fn usual_rows(x: &House, start: i64, minutes: i64, wh: f64) -> usize {
    let days = power_down::candidates(&tz(x.c()), start, minutes, now_ms());
    for (_, w) in &days {
        rows_in(x.c(), x.mains.1, *w, wh).await;
    }
    days.len()
}

/// A baseline known from `wh`, measured, on 10 days.
fn known(wh: f64) -> Baseline {
    Baseline {
        measured_wh: wh,
        estimated_wh: 0.0,
        days: 10,
        known_from: None,
    }
}

// ------------------------------------------------------------------ the baseline

/// For Thursday 8 October 2026 from 18:00 to 19:00: the latest 10 weekdays
/// before it are 7 October back to 24 September. 6 October was a holiday
/// and 1 October has no rows, so they are left out; 2 October went Away at
/// 18:40, a third of its window, and stays; the weekend and the eleventh
/// weekday back used much more and do not count. The median of the 8 days
/// left is the mean of 800 and 900 Wh.
#[tokio::test]
async fn the_median_of_the_same_window_on_the_latest_ten_days_of_its_type() {
    let x = house().await;
    let c = x.c();
    let tz = tz(c);
    let thursday = tz.local_day(at("2026-10-08T11:00:00Z"));
    let start = power_down::window_on(&tz, thursday, hm(18, 0), 60).0;
    let now = at("2026-10-08T11:00:00Z");
    let figures = [
        (thursday - 1, 900.0),
        (thursday - 2, 5000.0),
        (thursday - 3, 700.0),
        (thursday - 4, 5000.0),
        (thursday - 5, 5000.0),
        (thursday - 6, 1000.0),
        (thursday - 8, 800.0),
        (thursday - 9, 600.0),
        (thursday - 10, 1100.0),
        (thursday - 13, 500.0),
        (thursday - 14, 1200.0),
        (thursday - 15, 5000.0),
    ];
    for (d, wh) in figures {
        rows_in(c, x.mains.1, power_down::window_on(&tz, d, hm(18, 0), 60), wh).await;
    }
    // The 7th of October (1 October, thursday - 7) has no rows.
    mode_at(c, thursday - 2, 0, HomeMode::Holiday).await;
    mode_at(c, thursday - 1, 0, HomeMode::Home).await;
    mode_at(c, thursday - 6, hm(18, 40), HomeMode::Away).await;
    mode_at(c, thursday - 5, 0, HomeMode::Home).await;

    let days = power_down::candidates(&tz, start, 60, now);
    assert_eq!(days.len(), 10);
    assert_eq!(days[0].0, thursday - 1);
    assert_eq!(days[9].0, thursday - 14, "{days:?}");
    let b = power_down::baseline(c, "p_home", (start, 60), now, None)
        .await
        .unwrap();
    assert_eq!(b.days, 8, "{b:?}");
    assert!(close(b.measured_wh, 850.0), "{b:?}");
    assert!(close(b.estimated_wh, 0.0), "{b:?}");
    assert_eq!(b.known_from, None);
    assert_eq!(
        b.json(),
        json!({ "days": 8, "measured_wh": 850.0, "estimated_wh": 0.0 })
    );

    // A Saturday rests on Saturdays and Sundays alone: the 3rd and 4th.
    let saturday = thursday + 2;
    let sat = power_down::window_on(&tz, saturday, hm(18, 0), 60).0;
    let b = power_down::baseline(c, "p_home", (sat, 60), at("2026-10-10T11:00:00Z"), None)
        .await
        .unwrap();
    assert_eq!(b.days, 2, "{b:?}");

    // A day with a power-down hour of its own in its window is left out.
    power_down::put_for(
        c,
        power_down::new_hour(
            "p_home",
            "u_amy",
            (power_down::window_on(&tz, thursday - 1, hm(18, 0), 60).0, 30),
            known(900.0),
        ),
    )
    .await;
    let b = power_down::baseline(c, "p_home", (start, 60), now, None)
        .await
        .unwrap();
    assert_eq!(b.days, 7, "{b:?}");
    assert!(close(b.measured_wh, 800.0), "{b:?}");
}

/// With fewer than 3 days the baseline is not known: two days of rows are
/// known once tonight's window has ended, one day after tomorrow's; a home
/// whose only part is a constant estimate never is. `POST` refuses it with
/// the reason at `/start`, and the start sheet's call says when.
#[tokio::test]
async fn fewer_than_three_days_are_refused_with_when_it_will_be() {
    let x = house().await;
    let c = x.c();
    let tz = tz(c);
    let thursday = tz.local_day(at("2026-10-08T11:00:00Z"));
    let now = at("2026-10-08T11:00:00Z");
    let start = power_down::window_on(&tz, thursday + 7, hm(18, 0), 60).0;
    for d in [thursday - 1, thursday - 2] {
        rows_in(c, x.mains.1, power_down::window_on(&tz, d, hm(18, 0), 60), 900.0).await;
    }
    let b = power_down::baseline(c, "p_home", (start, 60), now, None)
        .await
        .unwrap();
    assert_eq!(b.days, 2);
    assert!(!b.known());
    // Today's window, 18:00 to 19:00 local (16:00 to 17:00 UTC).
    assert_eq!(b.known_from, Some(at("2026-10-08T18:00:00Z")), "{b:?}");
    assert_eq!(
        b.json(),
        json!({ "days": 2, "known_from": "2026-10-08T18:00:00.000Z" })
    );
    c.db.call(|dbs| {
        dbs.stats
            .execute(
                "DELETE FROM stat_hour WHERE start < ?1",
                params![at("2026-10-07T01:00:00Z")],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let b = power_down::baseline(c, "p_home", (start, 60), now, None)
        .await
        .unwrap();
    assert_eq!(b.days, 1);
    // Tomorrow, Friday 9 October.
    assert_eq!(b.known_from, Some(at("2026-10-09T18:00:00Z")), "{b:?}");

    // On the real clock: no rows at all, refused at /start, and the start
    // sheet's call says when it will be.
    let (a, _) = coming_window(c);
    let body = json!({ "start": format_rfc3339(a), "minutes": 60 });
    let r = req(c, &x.amy, "POST", "/energy/power-down", Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.json["error"]["field"], "/start", "{}", r.json);
    let r = req(
        c,
        &x.amy,
        "GET",
        &format!(
            "/energy/power-down/baseline?start={}&minutes=60",
            format_rfc3339(a)
        ),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["days"], 0, "{}", r.json);
    assert!(r.json["known_from"].is_string(), "{}", r.json);
    assert!(power_down::hours_of(c, "p_home").is_empty());

    // A home whose only part is a constant estimate: never known.
    let (h, p) = priced_home().await;
    let c = &h.core;
    let nas = meters(c, &[("nas", "nas", &["onoff"])])[0].0.clone();
    let r = req(
        c,
        &session(c, &p.person),
        "PATCH",
        &format!("/devices/{nas}"),
        Some(json!({ "parts": { "main": { "estimate": { "watts": 20, "constant": true } } } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let b = power_down::baseline(c, "p_home", (start, 60), now, None)
        .await
        .unwrap();
    assert_eq!(b, Baseline::default(), "{b:?}");
    assert_eq!(b.json(), json!({ "days": 0 }));
}

/// The night the clocks go back (Sunday 25 October 2026, 03:00 BST to
/// 02:00 GMT): a window from 01:00 for 120 minutes lasts 120 minutes that
/// night too, from 23:00 to 01:00 UTC, not to 03:00 by the clock. A Sunday
/// from 01:00 rests on it beside the Saturdays before and after: the median
/// of 2,000, 2,400 and 3,000 Wh. An hour set across the change has its 120
/// minutes too, and its result reads them.
#[tokio::test]
async fn a_window_across_a_clock_change() {
    let x = house().await;
    let c = x.c();
    let tz = tz(c);
    let sunday = tz.local_day(at("2026-10-25T13:00:00Z"));
    assert_eq!(
        power_down::window_on(&tz, sunday, hm(1, 0), 120),
        (at("2026-10-25T00:00:00Z"), at("2026-10-25T02:00:00Z"))
    );
    // Each night's rows, every hour of it: the Saturday before at 1,500 Wh
    // an hour, the night of the change at 1,200, the Saturday after at 1,000.
    for (d, wh) in [(sunday - 1, 1500.0), (sunday, 1200.0), (sunday + 6, 1000.0)] {
        let midnight = tz.at_day_time(d, 0);
        hours_of(c, x.mains.1, (midnight - 3 * HOUR, midnight + 8 * HOUR), wh).await;
    }
    let next = power_down::window_on(&tz, sunday + 7, hm(1, 0), 120);
    let now = at("2026-10-31T13:00:00Z");
    let b = power_down::baseline(c, "p_home", (next.0, 120), now, None)
        .await
        .unwrap();
    assert_eq!(b.days, 3, "{b:?}");
    assert!(close(b.measured_wh, 2400.0), "{b:?}");

    // An hour across the change: 120 minutes, its result their 2,400 Wh.
    let w = power_down::window_on(&tz, sunday, hm(1, 0), 120);
    let mut h = power_down::new_hour("p_home", "u_amy", (w.0, 120), known(3000.0));
    h.fixed = true;
    assert_eq!(h.end(), w.1);
    let id = h.id.clone();
    power_down::put_for(c, h).await;
    power_down::run_due(c, w.1 + power_down::SETTLE).await.unwrap();
    let h = power_down::hours_of(c, "p_home")
        .into_iter()
        .find(|h| h.id == id)
        .unwrap();
    let r = h.result.unwrap();
    assert_eq!(r["measured_wh"], 2400.0, "{r}");
    assert_eq!(r["saved_wh"], 600.0, "{r}");
    assert_eq!(r["direction"], "less", "{r}");
}

// ------------------------------------------------------------------ set, call off, take part

/// Pat, a parent, sets one; a second is refused while it is coming, also to
/// Amy; Mia, a Young one, Gina, a guest, and Vic may set none, and the
/// window's rules are kept. Mia reads it without who set it; Gina and Vic
/// read nothing of it. Mia may not call it off; Pat does, and it is gone.
#[tokio::test]
async fn set_refuse_a_second_call_off_and_who_may() {
    let x = house().await;
    let c = x.c();
    let (a, b) = coming_window(c);
    assert_eq!(usual_rows(&x, a, 60, 600.0).await, 10);
    let body = json!({ "start": format_rfc3339(a), "minutes": 60 });

    for s in [&x.mia, &x.gina, &x.vic] {
        let r = req(c, s, "POST", "/energy/power-down", Some(body.clone())).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        let r = req(
            c,
            s,
            "GET",
            &format!(
                "/energy/power-down/baseline?start={}&minutes=60",
                format_rfc3339(a)
            ),
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    }
    let now = now_ms();
    let next_5 = now - now.rem_euclid(5 * MINUTE) + 5 * MINUTE;
    for (bad, field) in [
        (json!({ "start": format_rfc3339(a), "minutes": 25 }), "/minutes"),
        (json!({ "start": format_rfc3339(a), "minutes": 62 }), "/minutes"),
        (json!({ "start": format_rfc3339(a), "minutes": 125 }), "/minutes"),
        (
            json!({ "start": format_rfc3339(a + MINUTE), "minutes": 60 }),
            "/start",
        ),
        (
            json!({ "start": format_rfc3339(next_5 + 20 * MINUTE), "minutes": 60 }),
            "/start",
        ),
        (
            json!({ "start": format_rfc3339(next_5 + 8 * DAY), "minutes": 60 }),
            "/start",
        ),
    ] {
        let r = req(c, &x.pat, "POST", "/energy/power-down", Some(bad.clone())).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {}", r.json);
        assert_eq!(r.json["error"]["field"], field, "{bad}: {}", r.json);
    }
    let r = req(
        c,
        &x.pat,
        "GET",
        &format!(
            "/energy/power-down/baseline?start={}&minutes=60",
            format_rfc3339(a)
        ),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "days": 10, "measured_wh": 600.0, "estimated_wh": 0.0 })
    );

    let r = req(c, &x.pat, "POST", "/energy/power-down", Some(body.clone())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    fits(&r.json);
    let h = &r.json["hour"];
    assert_eq!(h["state"], "coming", "{h}");
    assert_eq!(h["start"], json!(format_rfc3339(a)));
    assert_eq!(h["end"], json!(format_rfc3339(b)));
    assert_eq!(h["minutes"], 60);
    assert_eq!(h["by"], "u_pat");
    assert_eq!(
        h["baseline"],
        json!({ "days": 10, "measured_wh": 600.0, "estimated_wh": 0.0 })
    );
    assert_eq!(r.json["may_set"], true);
    let kept = power_down::hours_of(c, "p_home");
    assert_eq!(kept.len(), 1);
    let stored: Vec<String> =
        c.db.call(|dbs| {
            let mut st = dbs.home.prepare("SELECT doc FROM energy_power_down").unwrap();
            Ok(st
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect())
        })
        .await
        .unwrap();
    assert_eq!(serde_json::from_str::<Hour>(&stored[0]).unwrap(), kept[0]);

    // One at a time: another window too.
    for s in [&x.amy, &x.pat] {
        let other = json!({ "start": format_rfc3339(a + DAY), "minutes": 30 });
        let r = req(c, s, "POST", "/energy/power-down", Some(other)).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    }

    // Mia reads it, without who set it; Gina and Vic read nothing.
    let m = read(c, &x.mia).await;
    assert_eq!(m["may_set"], false);
    assert!(
        m["hour"].get("by").is_none() && m["hour"].get("joined").is_none(),
        "{m}"
    );
    assert_eq!(m["hour"]["took_part"], false);
    for s in [&x.gina, &x.vic] {
        assert_eq!(read(c, s).await, json!({ "may_set": false, "last": [] }));
    }

    // Called off: Mia may not, Pat does, and then none is coming.
    let r = req(c, &x.mia, "DELETE", "/energy/power-down", None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = req(c, &x.pat, "DELETE", "/energy/power-down", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits(&r.json);
    assert!(r.json.get("hour").is_none(), "{}", r.json);
    assert!(power_down::hours_of(c, "p_home").is_empty());
    let n: i64 =
        c.db.call(|dbs| {
            Ok(dbs
                .home
                .query_row("SELECT count(*) FROM energy_power_down", [], |r| r.get(0))
                .unwrap())
        })
        .await
        .unwrap();
    assert_eq!(n, 0);
    let r = req(c, &x.pat, "DELETE", "/energy/power-down", None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    // Set again, it may be: none is coming now.
    let r = req(c, &x.amy, "POST", "/energy/power-down", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
}

/// While an hour runs, Mia and Leo, Young ones, say "I took part", once
/// each; Amy and Pat, adults, may not, nor name a child off a wall panel;
/// naming someone needs a panel. Before an hour starts and once its result
/// is out nobody joins. Who took part is named only to those who may set
/// one; the home's energy so far stands beside the baseline by the minute.
#[tokio::test]
async fn a_young_one_may_not_set_one_and_joins_while_it_runs() {
    let x = house().await;
    let c = x.c();
    let now = now_ms();
    let start = now - now.rem_euclid(5 * MINUTE) - 10 * MINUTE;
    let coming = power_down::new_hour("p_home", "u_pat", (start + 2 * DAY, 60), known(600.0));
    power_down::put_for(c, coming.clone()).await;
    let r = req(c, &x.mia, "POST", "/energy/power-down/join", Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    c.db.call(|dbs| {
        dbs.home
            .execute("DELETE FROM energy_power_down", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    lock(&c.model).power_down.remove("p_home");

    let mut h = power_down::new_hour("p_home", "u_pat", (start, 60), known(600.0));
    h.fixed = true;
    power_down::put_for(c, h).await;
    rows_in(c, x.mains.1, (start, start + 10 * MINUTE), 50.0).await;
    for s in [&x.amy, &x.pat] {
        let r = req(c, s, "POST", "/energy/power-down/join", Some(json!({}))).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    }
    let r = req(
        c,
        &x.amy,
        "POST",
        "/energy/power-down/join",
        Some(json!({ "who": "u_mia" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    for s in [&x.mia, &x.mia, &x.leo] {
        let r = req(c, s, "POST", "/energy/power-down/join", Some(json!({}))).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        fits(&r.json);
        assert_eq!(r.json["hour"]["took_part"], true, "{}", r.json);
    }
    let m = read(c, &x.mia).await;
    assert_eq!(m["hour"]["team"], 2, "{m}");
    assert!(m["hour"].get("joined").is_none(), "{m}");
    let p = read(c, &x.pat).await;
    let h = &p["hour"];
    assert_eq!(h["state"], "running", "{h}");
    assert_eq!(h["joined"], json!(["u_mia", "u_leo"]), "{h}");
    assert_eq!(h["took_part"], false);
    let so_far = &h["so_far"];
    assert!(close(so_far["measured_wh"].as_f64().unwrap(), 50.0), "{so_far}");
    let by_now = so_far["baseline_wh"].as_f64().unwrap();
    assert!(
        (95.0..=155.0).contains(&by_now),
        "10 to 15 minutes of 60 of 600 Wh: {so_far}"
    );
    // Kept a field at a time: the document has both.
    let kept = power_down::load_for(c).await;
    assert_eq!(kept[0].joined, vec!["u_mia".to_owned(), "u_leo".to_owned()]);

    // Once its result is out, nobody joins any more.
    power_down::run_due(c, start + 70 * MINUTE).await.unwrap();
    let r = req(c, &x.mia, "POST", "/energy/power-down/join", Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
}

// ------------------------------------------------------------------ the result

/// Three hours of October: 600 Wh against a baseline of 1,000 is 400 Wh
/// saved, 40 %, EUR 0.10 at the window's price; 1,100 Wh is 100 Wh more,
/// told without blame; 1,020 Wh is about the same. Each is kept and listed,
/// the newest first, and read back after a restart; 13 months after its end
/// an hour goes.
#[tokio::test]
async fn the_result_a_saving_a_rise_the_money_kept_and_listed() {
    let x = house().await;
    let c = x.c();
    let tz = tz(c);
    let first = tz.local_day(at("2026-10-05T11:00:00Z"));
    let mut ids = Vec::new();
    for (k, wh) in [600.0, 1100.0, 1020.0].into_iter().enumerate() {
        let w = power_down::window_on(&tz, first + k as i64, hm(18, 0), 60);
        rows_in(c, x.mains.1, w, wh).await;
        let mut h = power_down::new_hour("p_home", "u_amy", (w.0, 60), known(1000.0));
        h.fixed = true;
        ids.push(h.id.clone());
        power_down::put_for(c, h).await;
        assert_eq!(power_down::next_at_for(c, w.0), Some(w.1 + power_down::SETTLE));
        power_down::run_due(c, w.1 + power_down::SETTLE).await.unwrap();
    }
    let hours = power_down::hours_of(c, "p_home");
    let r: Vec<Json> = hours.iter().map(|h| h.result.clone().unwrap()).collect();
    assert_eq!(
        r[0],
        json!({ "measured_wh": 600.0, "estimated_wh": 0.0, "saved_wh": 400.0, "share": 0.4, "direction": "less",
                "saved_cost": 0.1, "price": 0.25, "currency": "EUR" })
    );
    assert_eq!(r[1]["saved_wh"], -100.0);
    assert_eq!(r[1]["share"], -0.1);
    assert_eq!(r[1]["direction"], "more");
    assert_eq!(r[1]["saved_cost"], -0.025);
    assert_eq!(r[2]["direction"], "about");

    let notes = notes_of(c, "u_amy");
    let said: Vec<&str> = notes.iter().map(|n| n["message"].as_str().unwrap()).collect();
    assert_eq!(
        said,
        [
            "Power-down hour: the home used 600 Wh, 400 Wh less than usual (40 % less, EUR 0.10). 🌿 Well done, everyone!",
            "Power-down hour: the home used 1.1 kWh this time, usually 1 kWh. Thank you for taking part!",
            "Power-down hour: the home used 1.02 kWh, about as much as usual. Thank you for taking part!",
        ]
    );
    for w in ["blame", "too much", "fail"] {
        assert!(said.iter().all(|s| !s.contains(w)));
    }

    // Listed, the newest first.
    let v = read(c, &x.amy).await;
    let last: Vec<&str> = v["last"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert_eq!(last, [&ids[2], &ids[1], &ids[0]].map(String::as_str));
    assert_eq!(v["last"][2]["result"], r[0]);
    assert_eq!(v["last"][2]["state"], "ended");
    assert!(v.get("hour").is_none());

    // Kept: read back from home.db as they were.
    assert_eq!(power_down::load_for(c).await, hours);

    // An hour whose window had no readings has no result and tells nothing.
    let w = power_down::window_on(&tz, first + 10, hm(18, 0), 60);
    let mut h = power_down::new_hour("p_home", "u_amy", (w.0, 60), known(1000.0));
    h.fixed = true;
    let quiet = h.id.clone();
    power_down::put_for(c, h).await;
    power_down::run_due(c, w.1 + power_down::SETTLE).await.unwrap();
    let h = power_down::hours_of(c, "p_home")
        .into_iter()
        .find(|h| h.id == quiet)
        .unwrap();
    assert!(h.closed && h.result.is_none(), "{h:?}");
    assert_eq!(notes_of(c, "u_amy").len(), 3);

    // 13 months after its end, the first goes, on disk too.
    let end = hours[0].end();
    power_down::run_due(c, end + power_down::KEEP).await.unwrap();
    assert!(power_down::hours_of(c, "p_home").iter().all(|h| h.id != ids[0]));
    assert!(power_down::load_for(c).await.iter().all(|h| h.id != ids[0]));
}

/// The stars of a saving: only Amy, who set it, may give them, of the
/// newest hour with a result, with `less`, to each child who took part,
/// once. Her answer suggests one star for every 10 % saved with the lists
/// with rewards she may configure. They go through the power hunt's path
/// (`lists::more::give_stars_to`): each child's stars on the list, the hour
/// marked given in the same write, and never twice.
#[tokio::test]
async fn stars_for_each_child_who_joined_through_the_hunts_path() {
    let x = house().await;
    let c = x.c();
    let r = req(
        c,
        &x.amy,
        "POST",
        "/lists",
        Some(json!({ "name": "Chores", "kind": "chores" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let list = r.json["id"].as_str().unwrap().to_owned();
    let r = req(
        c,
        &x.amy,
        "PUT",
        &format!("/lists/{list}/rewards"),
        Some(json!({ "rewards": [{ "name": "Ice cream", "stars": 5 }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let give = async |s: &str, n: u8| {
        req(
            c,
            s,
            "POST",
            "/energy/power-down/stars",
            Some(json!({ "list": list, "stars": n })),
        )
        .await
    };
    // Nothing to give before a result.
    let r = give(&x.amy, 3).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);

    let tz = tz(c);
    let day = tz.local_day(at("2026-10-05T11:00:00Z"));
    let w = power_down::window_on(&tz, day, hm(18, 0), 60);
    rows_in(c, x.mains.1, w, 650.0).await;
    let mut h = power_down::new_hour("p_home", "u_amy", (w.0, 60), known(1000.0));
    h.fixed = true;
    h.joined = vec!["u_mia".into(), "u_leo".into()];
    power_down::put_for(c, h).await;
    power_down::run_due(c, w.1 + power_down::SETTLE).await.unwrap();

    let v = read(c, &x.amy).await;
    let h = &v["last"][0];
    assert_eq!(h["result"]["direction"], "less", "{h}");
    assert_eq!(h["suggested_stars"], 3, "35 % saved: {h}");
    assert_eq!(
        h["star_lists"],
        json!([{ "list": list, "name": "Chores" }]),
        "{h}"
    );
    // Pat did not set it: neither suggested to him nor his to give.
    let p = read(c, &x.pat).await;
    assert!(p["last"][0].get("suggested_stars").is_none(), "{p}");
    let r = give(&x.pat, 3).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = give(&x.mia, 3).await;
    assert!(
        r.status == StatusCode::FORBIDDEN || r.status == StatusCode::NOT_FOUND,
        "{}",
        r.json
    );
    for n in [0, 11] {
        let r = give(&x.amy, n).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    }
    // Through the hunt's path: each child's 3 stars on the list, once.
    let r = give(&x.amy, 3).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(power_down::hours_of(c, "p_home")[0].stars.is_some());
    assert!(
        r.json["last"][0].get("suggested_stars").is_none(),
        "given: {}",
        r.json
    );
    let stars = req(c, &x.amy, "GET", &format!("/lists/{list}"), None).await;
    assert_eq!(
        stars.json["stars"],
        json!({ "u_mia": 3, "u_leo": 3 }),
        "{}",
        stars.json
    );
    let r = give(&x.amy, 3).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "given already: {}", r.json);
    assert_eq!(
        req(c, &x.amy, "GET", &format!("/lists/{list}"), None).await.json["stars"],
        json!({ "u_mia": 3, "u_leo": 3 })
    );

    // A rise has no stars to give.
    let w2 = power_down::window_on(&tz, day + 1, hm(18, 0), 60);
    rows_in(c, x.mains.1, w2, 1300.0).await;
    let mut h = power_down::new_hour("p_home", "u_amy", (w2.0, 60), known(1000.0));
    h.fixed = true;
    h.joined = vec!["u_mia".into()];
    power_down::put_for(c, h).await;
    power_down::run_due(c, w2.1 + power_down::SETTLE).await.unwrap();
    let r = give(&x.amy, 3).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert!(read(c, &x.amy).await["last"][0].get("suggested_stars").is_none());
}

// ------------------------------------------------------------------ who is told

/// Set by Amy: Amy, Pat (German), Mia (a Young one, Polish) and Leo (a
/// Young one, Italian) are told, Gina (a guest) and Vic (the inner
/// circle) are not; then 10 minutes before it starts, its baseline fixed
/// then, and its result after it; and when one is called off. A Young one's
/// has no "Show me", whose place is the Kids view.
#[tokio::test]
async fn everyone_who_lives_here_is_told_in_their_language_and_no_guest() {
    let x = house().await;
    let c = x.c();
    let tz = tz(c);
    let (a, b) = coming_window(c);
    usual_rows(&x, a, 60, 600.0).await;
    let r = req(
        c,
        &x.amy,
        "POST",
        "/energy/power-down",
        Some(json!({ "start": format_rfc3339(a), "minutes": 60 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let set = |lang: &str| words::set(lang, &tz, (a, b), 600.0);
    for (who, lang) in [("u_amy", "en"), ("u_pat", "de"), ("u_mia", "pl"), ("u_leo", "it")] {
        let n = notes_of(c, who);
        assert_eq!(n.len(), 1, "{who}: {n:?}");
        assert_eq!(n[0]["message"], json!(set(lang)), "{who}");
        assert_eq!(n[0]["title"], words::words(lang).title, "{who}");
        assert_eq!(n[0]["importance"], "normal");
    }
    assert_eq!(
        notes_of(c, "u_amy")[0]["message"],
        json!(format!(
            "Power-down hour: {}. Let's use less than usual together: the home usually uses 600 Wh then.",
            words::when("en", &tz, a, b)
        ))
    );
    assert_eq!(
        notes_of(c, "u_amy")[0]["actions"],
        json!([{ "id": "show", "label": "Show me", "link": "/energy" }])
    );
    assert_eq!(notes_of(c, "u_pat")[0]["actions"][0]["label"], "Zeig es mir");
    assert_eq!(notes_of(c, "u_mia")[0]["actions"], json!([]));
    for who in ["u_gina", "u_vic"] {
        assert!(notes_of(c, who).is_empty(), "{who}");
    }

    // 10 minutes before: the baseline worked out again (now 700 Wh) and fixed.
    usual_rows(&x, a, 60, 700.0).await;
    assert_eq!(power_down::next_at_for(c, now_ms()), Some(a - power_down::REMIND));
    power_down::run_due(c, a - power_down::REMIND).await.unwrap();
    let h = &power_down::hours_of(c, "p_home")[0];
    assert!(h.fixed && h.reminded, "{h:?}");
    assert!(close(h.baseline.measured_wh, 700.0), "{h:?}");
    for (who, lang) in [("u_amy", "en"), ("u_pat", "de"), ("u_mia", "pl"), ("u_leo", "it")] {
        let n = notes_of(c, who);
        assert_eq!(n.len(), 2, "{who}: {n:?}");
        assert_eq!(
            n[1]["message"],
            json!(words::soon(lang, &tz, (a, b), 700.0)),
            "{who}"
        );
    }
    assert_eq!(
        notes_of(c, "u_amy")[1]["message"],
        json!(format!(
            "The power-down hour starts in 10 minutes ({}). Switch off what nobody needs: the home usually uses 700 Wh then.",
            words::span("en", &tz, a, b)
        ))
    );
    // Its result, in each language, with the leaf.
    rows_in(c, x.mains.1, (a, b), 490.0).await;
    power_down::run_due(c, b + power_down::SETTLE).await.unwrap();
    assert_eq!(
        notes_of(c, "u_amy")[2]["message"],
        "Power-down hour: the home used 490 Wh, 210 Wh less than usual (30 % less, EUR 0.05). 🌿 Well done, everyone!"
    );
    assert_eq!(
        notes_of(c, "u_pat")[2]["message"],
        "Stromsparstunde: Das Zuhause hat 490 Wh verbraucht, 210 Wh weniger als üblich (30 % weniger, 0,05 EUR). 🌿 Gut gemacht, alle zusammen!"
    );
    assert_eq!(
        notes_of(c, "u_mia")[2]["message"],
        "Godzina oszczędzania: dom zużył 490 Wh, o 210 Wh mniej niż zwykle (o 30% mniej, 0,05 EUR). 🌿 Brawo, wszyscy!"
    );
    assert_eq!(
        notes_of(c, "u_leo")[2]["message"],
        "Ora del risparmio: la casa ha consumato 490 Wh, 210 Wh in meno del solito (30\u{a0}% in meno, 0,05 EUR). 🌿 Bravi tutti!"
    );
    for who in ["u_gina", "u_vic"] {
        assert!(notes_of(c, who).is_empty(), "{who}");
    }

    // A result a day late (the hub was off) is kept and not told.
    lock(&c.notifications).clear();
    let (a2, b2) = (a + DAY, b + DAY);
    rows_in(c, x.mains.1, (a2, b2), 490.0).await;
    let mut h = power_down::new_hour("p_home", "u_amy", (a2, 60), known(700.0));
    h.fixed = true;
    let late = h.id.clone();
    power_down::put_for(c, h).await;
    power_down::run_due(c, b2 + DAY + HOUR).await.unwrap();
    assert!(
        power_down::hours_of(c, "p_home")
            .iter()
            .any(|h| h.id == late && h.result.is_some())
    );
    assert!(notes_of(c, "u_amy").is_empty());

    // Called off: told too.
    lock(&c.model).power_down.remove("p_home");
    c.db.call(|dbs| {
        dbs.home
            .execute("DELETE FROM energy_power_down", [])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let r = req(
        c,
        &x.pat,
        "POST",
        "/energy/power-down",
        Some(json!({ "start": format_rfc3339(a), "minutes": 60 })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = req(c, &x.pat, "DELETE", "/energy/power-down", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for (who, lang) in [("u_amy", "en"), ("u_pat", "de"), ("u_mia", "pl"), ("u_leo", "it")] {
        let n = notes_of(c, who);
        assert_eq!(n.len(), 2, "{who}: {n:?}");
        assert_eq!(n[1]["message"], json!(words::off(lang, &tz, (a, b))), "{who}");
    }
    assert!(notes_of(c, "u_gina").is_empty());
}

/// Every text in each language: its placeholders, the day and the month as
/// a date names them, energy as the interface writes it, and English for a
/// language with no table.
#[test]
fn every_text_in_each_language() {
    let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    // Saturday 5 December 2026, 18:00 to 19:00 GMT.
    let (a, b) = (at("2026-12-05T18:00:00Z"), at("2026-12-05T19:00:00Z"));
    let when: Vec<String> = ["en", "de", "pl", "it"]
        .iter()
        .map(|l| words::when(l, &tz, a, b))
        .collect();
    assert_eq!(
        when,
        [
            "Saturday 5 December, 18:00–19:00",
            "Samstag, 5. Dezember, 18:00–19:00",
            "sobota, 5 grudnia, 18:00–19:00",
            "sabato 5 dicembre, 18:00–19:00",
        ]
    );
    for l in LANGUAGES {
        let w = words::words(l);
        assert!(w.set.contains("{when}") && w.set.contains("{usual}"), "{l}");
        assert!(w.soon.contains("{span}") && w.soon.contains("{usual}"), "{l}");
        assert!(w.off.contains("{when}"), "{l}");
        for k in ["{used}", "{saved}", "{share}"] {
            assert!(w.less.contains(k), "{l} {k}");
        }
        assert!(
            w.share_money.contains("{p}") && w.share_money.contains("{money}"),
            "{l}"
        );
        assert!(w.about.contains("{used}") && !w.about.contains("{usual}"), "{l}");
        assert!(w.more.contains("{used}") && w.more.contains("{usual}"), "{l}");
        assert!(
            w.less.contains('🌿') && !w.more.contains('🌿') && !w.about.contains('🌿'),
            "{l}"
        );
        let r = json!({ "measured_wh": 600.0, "estimated_wh": 0.0, "saved_wh": 300.0, "share": 0.3, "direction": "less",
                        "saved_cost": 0.08, "currency": "EUR" });
        let filled = [
            words::set(l, &tz, (a, b), 920.0),
            words::soon(l, &tz, (a, b), 920.0),
            words::off(l, &tz, (a, b)),
            words::result(l, &r, 900.0),
            words::result(
                l,
                &json!({ "measured_wh": 900.0, "estimated_wh": 0.0, "saved_wh": 0.0, "direction": "about" }),
                900.0,
            ),
            words::result(
                l,
                &json!({ "measured_wh": 990.0, "estimated_wh": 0.0, "saved_wh": -90.0, "direction": "more" }),
                900.0,
            ),
        ];
        for s in &filled {
            assert!(!s.contains('{') && !s.contains('}'), "{l}: {s}");
        }
    }
    assert_eq!(words::words("tr"), words::words("en"));
    assert_eq!(words::words("de-AT"), words::words("de"));
    for (wh, en, de) in [
        (920.0, "920 Wh", "920 Wh"),
        (999.6, "1 kWh", "1 kWh"),
        (1250.0, "1.25 kWh", "1,25 kWh"),
        (1200.0, "1.2 kWh", "1,2 kWh"),
        (12_345.0, "12.3 kWh", "12,3 kWh"),
        (-300.0, "-300 Wh", "-300 Wh"),
    ] {
        assert_eq!(words::energy("en", wh), en);
        assert_eq!(words::energy("de", wh), de);
    }
    let r = json!({ "measured_wh": 610.0, "estimated_wh": 10.0, "saved_wh": 290.0, "share": 0.3152, "direction": "less" });
    assert_eq!(
        words::result("en", &r, 910.0),
        "Power-down hour: the home used 620 Wh, 290 Wh less than usual (32 % less). 🌿 Well done, everyone!"
    );
    assert_eq!(
        words::set("de", &tz, (a, b), 920.0),
        "Stromsparstunde: Samstag, 5. Dezember, 18:00–19:00. Verbrauchen wir gemeinsam weniger als üblich: Das Zuhause braucht dann üblicherweise 920 Wh."
    );
}

/// A home's hours go with it: `forget` on its move away or removal, and
/// off the model.
#[tokio::test]
async fn a_home_s_hours_go_with_it() {
    let (h, _) = priced_home().await;
    let c = &h.core;
    let w = (at("2026-10-05T17:00:00Z"), 60);
    power_down::put_for(c, power_down::new_hour("p_home", "u_amy", w, known(500.0))).await;
    power_down::put_for(c, power_down::new_hour("p_other", "u_olga", w, known(500.0))).await;
    c.db.call(|dbs| power_down::forget(&dbs.home, "p_home"))
        .await
        .unwrap();
    lock(&c.model).power_down.remove("p_home");
    assert!(power_down::hours_of(c, "p_home").is_empty());
    let kept = power_down::load_for(c).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].home, "p_other");
}

/// (Review B.6) The power-down hour counts the home by the same structure as
/// `GET /energy`: a grid meter inside the grid meter once, and a plug under
/// a circuit whose helper counts it inside that circuit.
#[tokio::test]
async fn the_home_parts_follow_the_roles_nesting_and_helpers() {
    let h = crate::api::tests::home().await;
    let c = &h.core;
    let ids = meters(
        c,
        &[
            ("main", "energy_meter", &["energy_meter"]),
            ("sub", "energy_meter", &["energy_meter"]),
        ],
    );
    let set = |d: &str, e: crate::energy::roles::PartEnergy| {
        if let Some(x) = lock(&c.model).devices.get_mut(d) {
            x.parts.entry("main".into()).or_default().energy = Some(e);
        }
    };
    let grid = || crate::energy::roles::PartEnergy {
        role: Some(crate::energy::roles::Role::Grid),
        ..Default::default()
    };
    set(&ids[0].0, grid());
    set(
        &ids[1].0,
        crate::energy::roles::PartEnergy {
            parent: Some(crate::energy::roles::PartRef::new(&ids[0].0, "main")),
            ..grid()
        },
    );
    let home = crate::model::FIRST_HOME;
    let parts = power_down::home_parts(&lock(&c.model), home);
    let got: Vec<&str> = parts.iter().map(|p| p.device.as_str()).collect();
    assert_eq!(got, [ids[0].0.as_str()], "the sub-meter is inside the grid");
}
