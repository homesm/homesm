//! Always on and constant power, through the API as the program serves it:
//! the always-on figure from the grid meter's power and from a meter of
//! energy only (not with solar or a battery), from estimates alone and from parts measured and estimated,
//! for a person who may not see the meter or every part, over fewer days
//! and none, valued at the fixed price and at an hourly price device's; a
//! constant estimate and a load helper counted in `/energy`.
//!
//! The statistics rows of the window are written into `stats.db` as the
//! minute's batch writes them, around the real clock, since the 5-minute
//! rows are read as kept from now.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability};
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

const MODULE: &str = "zigbee";

/// A device of the module with parts and their capabilities.
fn device_of(id: &str, kind: &str, parts: &[(&str, &[&str])]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        parts
            .iter()
            .map(|(p, caps)| Part::new(*p, caps.iter().map(|c| PartCapability::new(c)).collect()))
            .collect(),
    )
    .kind(kind)
    .model("Test")
}

fn device(id: &str, kind: &str, caps: &[&str]) -> proto::Device {
    device_of(id, kind, &[("main", caps)])
}

fn id_of(c: &Core, mdev: &str) -> String {
    lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// The number of a value, made as the core makes it when first needed.
fn value_of(c: &Core, device: &str, part: &str, cap: &str, value: &str) -> i64 {
    lock(&c.model)
        .value_id(&(device.into(), part.into(), cap.into(), value.into()))
        .0
}

/// 5-minute rows of a value: (start, mean, flags).
async fn five_min(c: &Arc<Core>, value: i64, rows: Vec<(i64, f64, u32)>) {
    c.db.call(move |dbs| {
        for (start, mean, flags) in rows {
            dbs.stats
                .execute(
                    "INSERT INTO stat_5min (q, value_id, start, mean, min, max, last, n, flags) VALUES (?2 / 900000, ?1, ?2, ?3, ?3, ?3, ?3, 1, ?4)",
                    params![value, start, mean, flags],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// Hourly rows of a total: (start, energy in the hour, flags).
async fn hourly_sums(c: &Arc<Core>, value: i64, rows: Vec<(i64, f64, u32)>) {
    c.db.call(move |dbs| {
        for (start, sum, flags) in rows {
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, sum, last, n, flags) VALUES (?2 / 86400000, ?1, ?2, ?3, ?3, 1, ?4)",
                    params![value, start, sum, flags],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// Hourly rows of a price: (start, mean).
async fn hourly_means(c: &Arc<Core>, value: i64, rows: Vec<(i64, f64)>) {
    c.db.call(move |dbs| {
        for (start, mean) in rows {
            dbs.stats
                .execute(
                    "INSERT INTO stat_hour (d, value_id, start, mean, min, max, last, n) VALUES (?2 / 86400000, ?1, ?2, ?3, ?3, ?3, ?3, 1)",
                    params![value, start, mean],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// The window asked at now: the home's time zone, now, and the midnights of
/// its 7 days and of the day after them.
struct Window {
    tz: TimeZone,
    now: i64,
    days: Vec<i64>,
}

impl Window {
    fn of(c: &Core) -> Window {
        Window::asked(c, now_ms())
    }
    /// A window without a change of the clocks, whose night has other hours.
    fn steady(c: &Core) -> Window {
        Window::asked(c, parse_rfc3339("2026-11-18T12:00:00Z").unwrap())
    }
    /// The window asked at `at` (in `now`).
    fn asked(c: &Core, at: i64) -> Window {
        let tz = lock(&c.model).meta.tz.clone();
        let today = tz.local_day(at);
        let days = (today - 7..=today).map(|d| tz.at_day_time(d, 0)).collect();
        Window { tz, now: at, days }
    }
    /// Day `k`'s midnight and `hours` after it.
    fn at(&self, k: usize, hours: i64) -> i64 {
        self.days[k] + hours * HOUR
    }
    fn from(&self) -> i64 {
        self.days[0]
    }
    fn to(&self) -> i64 {
        self.days[7]
    }
    /// Every whole hour of UTC of the window, from the first at or after
    /// its start.
    fn hours(&self) -> Vec<i64> {
        let first = self.from() + (HOUR - self.from().rem_euclid(HOUR)) % HOUR;
        (0..)
            .map(|i| first + i * HOUR)
            .take_while(|h| *h < self.to())
            .collect()
    }
}

/// The power rows of each day of the window: a low at 03:00, the day's own
/// at the rest.
async fn daily_lows(c: &Arc<Core>, w: &Window, value: i64, lows: &[f64]) {
    let mut rows = Vec::new();
    for (k, low) in lows.iter().enumerate() {
        rows.push((w.at(k, 1), low + 400.0, 0));
        rows.push((w.at(k, 3), *low, 0));
        rows.push((w.at(k, 13), low + 1000.0, 0));
    }
    five_min(c, value, rows).await;
}

/// Asks for the always-on figure at `at` and checks the answer against the
/// contract (`EnergyAlwaysOn`).
async fn always_on(c: &Arc<Core>, s: &str, at: i64) -> Json {
    let r = call(
        c,
        As::Cookie(s),
        None,
        "GET",
        &format!("/energy/always-on?at={}", format_rfc3339(at)),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    fits("EnergyAlwaysOn", &r.json);
    r.json
}

fn fits(schema: &str, v: &Json) {
    let root: Json = serde_saphyr::from_str(include_str!("../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::tests::conforms(
        &root["components"]["schemas"][schema],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

async fn patch(c: &Arc<Core>, s: &str, device: &str, body: Json) -> crate::api::tests::Answer {
    call(
        c,
        As::Cookie(s),
        None,
        "PATCH",
        &format!("/devices/{device}"),
        Some(body),
        &[],
    )
    .await
}

async fn estimate(c: &Arc<Core>, s: &str, device: &str, e: Json) -> crate::api::tests::Answer {
    patch(c, s, device, json!({ "parts": { "main": { "estimate": e } } })).await
}

async fn load_helper(c: &Arc<Core>, s: &str, name: &str, watts: f64) -> String {
    let r = call(
        c,
        As::Cookie(s),
        None,
        "POST",
        "/devices/helpers",
        Some(json!({ "name": name, "type": "load", "watts": watts, "place": "p_hall" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["id"].as_str().unwrap().to_owned()
}

/// The named parts as (device, watts, estimated, how).
fn named(v: &Json) -> Vec<(String, f64, bool, String)> {
    v["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["device"].as_str().unwrap().to_owned(),
                p["watts"].as_f64().unwrap(),
                p["estimated"].as_bool().unwrap(),
                p["how"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn part(device: &str, watts: f64, estimated: bool, how: &str) -> (String, f64, bool, String) {
    (device.to_owned(), watts, estimated, how.to_owned())
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// The home's time zone.
fn zone(c: &Core, name: &str) {
    let mut m = lock(&c.model);
    m.meta.time_zone = name.into();
    m.meta.tz = TimeZone::named(name).unwrap();
}

/// An energy meter's hourly rows over the window, its energy each hour by
/// the night it is in (by its morning's day, 0 the window's first) and its
/// local hour; none for no row.
async fn nights(c: &Arc<Core>, w: &Window, value: i64, sum: impl Fn(usize, u32, i64) -> Option<(f64, u32)>) {
    let first = w.tz.local_day(w.from());
    let mut rows = Vec::new();
    for hour in w.hours() {
        let local = w.tz.civil(hour).hour;
        let night = (w.tz.local_day(hour) - first + i64::from(local >= 12)) as usize;
        if let Some((x, flags)) = sum(night, local, hour) {
            rows.push((hour, x, flags));
        }
    }
    hourly_sums(c, value, rows).await;
}

async fn get(c: &Arc<Core>, s: &str, path: &str) -> Json {
    let r = call(c, As::Cookie(s), None, "GET", path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.json);
    r.json
}

fn f(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

/// A mains meter that measures power and the whole home, and a fridge plug
/// behind it: each day's lowest 5-minute mean, a 0 W mean (a power cut) and
/// a flagged row passed over, and the median of the 7 days' lows; the plug
/// named, and what it leaves unexplained; a year at the home's price.
#[tokio::test]
async fn from_the_grid_meter_s_power_the_median_of_the_days_lows() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", None)));
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("fridge", "plug", &["onoff", "power_measurement", "energy_meter"]),
        ],
        true,
    );
    let (mains, fridge) = (id_of(c, "mains"), id_of(c, "fridge"));
    let r = patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let w = Window::of(c);
    let power = value_of(c, &mains, "main", "power_measurement", "power");
    // The median is 66 W; the lowest 60, the mean 76.
    daily_lows(c, &w, power, &[60.0, 61.0, 62.0, 66.0, 90.0, 95.0, 100.0]).await;
    five_min(
        c,
        power,
        vec![
            // A power cut on the day of 100 W, and a row flagged on the day
            // of 95 W: neither is the day's low.
            (w.at(6, 4), 0.0, 0),
            (w.at(5, 4), 10.0, crate::history::flag::SPREAD),
            // Energy returned at noon.
            (w.at(4, 12), -800.0, 0),
        ],
    )
    .await;
    let plug = value_of(c, &fridge, "main", "power_measurement", "power");
    daily_lows(c, &w, plug, &[30.0; 7]).await;

    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["source"], "meter", "{v}");
    assert_eq!(v["method"], "power", "{v}");
    assert!(close(v["watts"].as_f64().unwrap(), 66.0), "{v}");
    assert!(close(v["measured_watts"].as_f64().unwrap(), 66.0), "{v}");
    assert!(close(v["estimated_watts"].as_f64().unwrap(), 0.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
    assert_eq!(parse_rfc3339(v["from"].as_str().unwrap()), Some(w.from()), "{v}");
    assert_eq!(parse_rfc3339(v["to"].as_str().unwrap()), Some(w.to()), "{v}");
    assert_eq!(named(&v), vec![part(&fridge, 30.0, false, "power")], "{v}");
    assert!(close(v["rest_watts"].as_f64().unwrap(), 36.0), "{v}");
    assert!(close(v["year_wh"].as_f64().unwrap(), 66.0 * 8760.0), "{v}");
    assert_eq!(
        (v["currency"].as_str(), v["price"].as_f64()),
        (Some("EUR"), Some(0.25)),
        "{v}"
    );
    assert!(close(v["year_cost"].as_f64().unwrap(), 144.54), "{v}");
}

/// A mains meter of energy only: each night's quietest three whole hours
/// that start from 22:00 to 04:00, a flagged hour and an hour with no row
/// breaking a run, quieter hours in the evening and the morning outside it;
/// the median of the nights'.
#[tokio::test]
async fn from_a_meter_of_energy_only_its_quietest_three_night_hours() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    let r = patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let w = Window::steady(c);
    let energy = value_of(c, &mains, "main", "energy_meter", "imported");
    // Each night's quiet hours, in watt-hours an hour: their median is 48.
    let quiet = [40.0, 50.0, 45.0, 60.0, 55.0, 42.0, 48.0];
    let first = w.tz.local_day(w.from());
    let mut rows = Vec::new();
    for hour in w.hours() {
        let local = w.tz.civil(hour).hour;
        // The night by its morning's day, 0 the window's first.
        let night = (w.tz.local_day(hour) - first + i64::from(local >= 12)) as usize;
        let q = quiet.get(night).copied().unwrap_or(300.0);
        let (sum, flags) = match (night, local) {
            // A quieter run from 22:00 with its 23:00 flagged; the night's
            // quiet run from 02:00.
            (1, 22 | 0) => (Some(10.0), 0),
            (1, 23) => (Some(10.0), crate::history::flag::SPREAD),
            (1 | 4, 1) => (Some(300.0), 0),
            (1 | 4, 2..=4) => (Some(q), 0),
            // A quieter run from 22:00 with no row at 23:00.
            (4, 22 | 0) => (Some(5.0), 0),
            (4, 23) => (None, 0),
            (0..=6, 1..=3) => (Some(q), 0),
            // Quieter still, but in the evening and the morning.
            (3, 19..=21) | (6, 5..=7) => (Some(1.0), 0),
            _ => (Some(300.0), 0),
        };
        if let Some(s) = sum {
            rows.push((hour, s, flags));
        }
    }
    hourly_sums(c, energy, rows).await;

    let v = always_on(c, &sa, w.now).await;
    assert_eq!(
        (v["source"].as_str(), v["method"].as_str()),
        (Some("meter"), Some("quiet_hours")),
        "{v}"
    );
    assert!(close(v["watts"].as_f64().unwrap(), 48.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
    assert!(
        close(v["rest_watts"].as_f64().unwrap(), 48.0),
        "nothing named: {v}"
    );
    assert!(
        v.get("currency").is_none() && v.get("year_cost").is_none(),
        "no price: {v}"
    );
}

/// No meter and nothing measured: a television's power when off, a
/// router's constant estimate and a load helper, all estimated, the largest
/// first; a lamp estimated by its time on has no share.
#[tokio::test]
async fn from_estimates_alone_power_when_off_a_constant_estimate_and_a_load_helper() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("tv", "tv", &["onoff"]),
            device("router", "router", &["temperature_measurement"]),
            device("lamp", "light", &["onoff"]),
        ],
        true,
    );
    let (tv, router, lamp) = (id_of(c, "tv"), id_of(c, "router"), id_of(c, "lamp"));
    let r = estimate(c, &sa, &tv, json!({ "watts": 100, "off_watts": 3 })).await;
    assert_eq!(
        r.json["parts"][0]["estimate"],
        json!({ "watts": 100.0, "off_watts": 3.0 }),
        "{}",
        r.json
    );
    let r = estimate(c, &sa, &router, json!({ "watts": 12, "constant": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json["parts"][0]["estimate"],
        json!({ "watts": 12.0, "constant": true }),
        "{}",
        r.json
    );
    let r = estimate(c, &sa, &lamp, json!({ "watts": 8 })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // A load needs its watts.
    for body in [
        json!({ "name": "Pump", "type": "load" }),
        json!({ "name": "Pump", "type": "load", "watts": 0 }),
    ] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "POST",
            "/devices/helpers",
            Some(body),
            &[],
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("/watts")),
            "{}",
            r.json
        );
    }
    let fridge = load_helper(c, &sa, "Fridge", 40.0).await;
    {
        let m = lock(&c.model);
        let d = &m.devices[&fridge];
        assert_eq!(d.place.as_deref(), Some("p_hall"));
        assert!(d.info.parts[0].capabilities.is_empty(), "a load has no value");
        assert_eq!(d.json()["helper"], json!({ "type": "load", "watts": 40.0 }));
    }

    let v = always_on(c, &sa, now_ms()).await;
    assert_eq!(v["source"], "parts", "{v}");
    assert!(v.get("method").is_none() && v.get("rest_watts").is_none(), "{v}");
    assert!(close(v["watts"].as_f64().unwrap(), 55.0), "{v}");
    assert!(close(v["measured_watts"].as_f64().unwrap(), 0.0), "{v}");
    assert!(close(v["estimated_watts"].as_f64().unwrap(), 55.0), "{v}");
    assert_eq!(v["days"], 0, "{v}");
    assert_eq!(
        named(&v),
        vec![
            part(&fridge, 40.0, true, "constant"),
            part(&router, 12.0, true, "constant"),
            part(&tv, 3.0, true, "off_watts"),
        ],
        "{v}"
    );
}

/// Parts measured and estimated, apart: a plug's power, a clamp's meter
/// (its phase beside it not again), a plug of energy only by its quiet
/// hours, and a router's constant estimate; a lamp's plug at 0 W while off
/// is 0 W and not named; a home battery has no share.
#[tokio::test]
async fn mixed_parts_are_measured_and_estimated_apart() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
            device_of(
                "clamp",
                "energy_meter",
                &[
                    ("total", &["power_measurement", "energy_meter"]),
                    ("l1", &["power_measurement"]),
                ],
            ),
            device("eplug", "plug", &["onoff", "energy_meter"]),
            device("lampplug", "plug", &["onoff", "power_measurement"]),
            device("battery", "battery", &["power_measurement", "energy_storage"]),
            device("router", "router", &["temperature_measurement"]),
        ],
        true,
    );
    let ids = ["plug", "clamp", "eplug", "lampplug", "battery", "router"].map(|x| id_of(c, x));
    let [plug, clamp, eplug, lampplug, battery, router] = &ids;
    let r = estimate(c, &sa, router, json!({ "watts": 12, "constant": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let w = Window::of(c);
    let pw = |d: &str, p: &str| value_of(c, d, p, "power_measurement", "power");
    daily_lows(c, &w, pw(plug, "main"), &[20.0; 7]).await;
    daily_lows(c, &w, pw(clamp, "total"), &[25.0; 7]).await;
    daily_lows(c, &w, pw(clamp, "l1"), &[10.0; 7]).await;
    daily_lows(c, &w, pw(battery, "main"), &[500.0; 7]).await;
    // A lamp's plug: off at 0 W, on now and then.
    let mut rows = Vec::new();
    for k in 0..7 {
        rows.push((w.at(k, 1), 0.0, 0));
        rows.push((w.at(k, 20), 5.0, 0));
    }
    five_min(c, pw(lampplug, "main"), rows).await;
    // A plug of energy only: 6 Wh an hour at night, 100 by day.
    let rows = w
        .hours()
        .into_iter()
        .map(|hour| {
            let local = w.tz.civil(hour).hour;
            (hour, if (1..=5).contains(&local) { 6.0 } else { 100.0 }, 0)
        })
        .collect();
    hourly_sums(c, value_of(c, eplug, "main", "energy_meter", "imported"), rows).await;

    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["source"], "parts", "{v}");
    assert!(close(v["watts"].as_f64().unwrap(), 63.0), "{v}");
    assert!(close(v["measured_watts"].as_f64().unwrap(), 51.0), "{v}");
    assert!(close(v["estimated_watts"].as_f64().unwrap(), 12.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
    assert_eq!(
        named(&v),
        vec![
            part(clamp, 25.0, false, "power"),
            part(plug, 20.0, false, "power"),
            part(router, 12.0, true, "constant"),
            part(eplug, 6.0, false, "quiet_hours"),
        ],
        "{v}"
    );
    assert_eq!(v["parts"][0]["part"], "total", "{v}");
}

/// Who sees what: an administrator gets the meter, every part and the rest;
/// a person who may not see the meter's part gets the parts they may see,
/// and a part they may not see is never named; one who sees the meter and
/// one plug gets the meter, that plug, and the rest holding the others.
#[tokio::test]
async fn a_person_who_may_not_see_the_meter_gets_the_parts_they_may_see() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("fridge", "plug", &["onoff", "power_measurement"]),
            device("tvplug", "plug", &["onoff", "power_measurement"]),
            device("router", "router", &["temperature_measurement"]),
        ],
        true,
    );
    let [mains, fridge, tvplug, router] = ["mains", "fridge", "tvplug", "router"].map(|x| id_of(c, x));
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    estimate(c, &sa, &router, json!({ "watts": 12, "constant": true })).await;
    let w = Window::of(c);
    for (d, low) in [(&mains, 100.0), (&fridge, 30.0), (&tvplug, 15.0)] {
        daily_lows(
            c,
            &w,
            value_of(c, d, "main", "power_measurement", "power"),
            &[low; 7],
        )
        .await;
    }

    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["source"], "meter", "{v}");
    assert!(close(v["watts"].as_f64().unwrap(), 100.0), "{v}");
    assert_eq!(
        named(&v),
        vec![
            part(&fridge, 30.0, false, "power"),
            part(&tvplug, 15.0, false, "power"),
            part(&router, 12.0, true, "constant"),
        ],
        "{v}"
    );
    assert!(close(v["rest_watts"].as_f64().unwrap(), 43.0), "{v}");

    let sees = |devices: &[&String]| Rights {
        home: Right::None,
        devices: devices.iter().map(|d| ((*d).clone(), Right::See)).collect(),
        ..Rights::default()
    };
    let bo = person(c, "bo", sees(&[&fridge, &router])).await;
    let v = always_on(c, &session(c, &bo), w.now).await;
    assert_eq!(v["source"], "parts", "{v}");
    assert!(close(v["watts"].as_f64().unwrap(), 42.0), "{v}");
    assert!(close(v["measured_watts"].as_f64().unwrap(), 30.0), "{v}");
    assert!(close(v["estimated_watts"].as_f64().unwrap(), 12.0), "{v}");
    assert_eq!(
        named(&v),
        vec![
            part(&fridge, 30.0, false, "power"),
            part(&router, 12.0, true, "constant")
        ],
        "{v}"
    );
    assert!(
        !v.to_string().contains(tvplug.as_str()) && !v.to_string().contains(mains.as_str()),
        "{v}"
    );

    let cy = person(c, "cy", sees(&[&mains, &fridge])).await;
    let v = always_on(c, &session(c, &cy), w.now).await;
    assert_eq!(v["source"], "meter", "{v}");
    assert_eq!(named(&v), vec![part(&fridge, 30.0, false, "power")], "{v}");
    assert!(close(v["rest_watts"].as_f64().unwrap(), 70.0), "{v}");
}

/// No data: nothing is known; then 3 days of the 7: their median, and
/// `days` says 3.
#[tokio::test]
async fn fewer_than_seven_days_and_none() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", None)));
    c.module_devices(
        MODULE,
        vec![device(
            "mains",
            "energy_meter",
            &["power_measurement", "energy_meter"],
        )],
        true,
    );
    let mains = id_of(c, "mains");
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::of(c);

    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["watts"], Json::Null, "{v}");
    assert_eq!(
        (v["source"].as_str(), v["days"].as_i64()),
        (Some("parts"), Some(0)),
        "{v}"
    );
    assert_eq!(v["parts"], json!([]), "{v}");
    assert!(v.get("year_wh").is_none() && v.get("year_cost").is_none(), "{v}");
    assert_eq!(v["price"], 0.25, "{v}");

    let power = value_of(c, &mains, "main", "power_measurement", "power");
    let rows = [(2, 60.0), (4, 80.0), (6, 70.0)]
        .into_iter()
        .map(|(k, low)| (w.at(k, 3), low, 0))
        .collect();
    five_min(c, power, rows).await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(
        (v["source"].as_str(), v["days"].as_i64()),
        (Some("meter"), Some(3)),
        "{v}"
    );
    assert!(close(v["watts"].as_f64().unwrap(), 70.0), "{v}");
    assert!(close(v["year_cost"].as_f64().unwrap(), 153.3), "{v}");
}

/// A year's cost at the home's fixed price, then under a tariff of an
/// hourly price device's prices: the mean of the window's hours, as the
/// tariff prices each.
#[tokio::test]
async fn the_year_s_cost_at_the_fixed_price_and_at_an_hourly_price_device_s() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", None)));
    c.module_devices(
        MODULE,
        vec![device("router", "router", &["temperature_measurement"])],
        true,
    );
    let router = id_of(c, "router");
    estimate(c, &sa, &router, json!({ "watts": 10, "constant": true })).await;
    let w = Window::of(c);

    let v = always_on(c, &sa, w.now).await;
    assert!(close(v["year_wh"].as_f64().unwrap(), 87_600.0), "{v}");
    assert!(close(v["year_cost"].as_f64().unwrap(), 21.9), "{v}");
    assert_eq!(v["price"], 0.25, "{v}");

    // A price device: 0.10 for the window's first half, 0.30 for the rest.
    c.module_devices(
        "online",
        vec![device_of(
            "prices",
            "power_grid",
            &[("now", &["electricity_price"])],
        )],
        true,
    );
    let prices = lock(&c.model).device_id_for("online", "prices").cloned().unwrap();
    let hours = w.hours();
    let half = hours.len() / 2;
    let rows: Vec<(i64, f64)> = hours
        .iter()
        .enumerate()
        .map(|(i, h)| (*h, if i < half { 0.10 } else { 0.30 }))
        .collect();
    let mean = rows.iter().map(|r| r.1).sum::<f64>() / rows.len() as f64;
    hourly_means(c, value_of(c, &prices, "now", "electricity_price", "price"), rows).await;
    // Unused while the home's tariff is its fixed price.
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["price"], 0.25, "{v}");
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::device(&prices, 0.25, "EUR", None)));
    let v = always_on(c, &sa, w.now).await;
    assert!(
        close(v["price"].as_f64().unwrap(), (mean * 1e4).round() / 1e4),
        "{mean}: {v}"
    );
    assert!(
        close(
            v["year_cost"].as_f64().unwrap(),
            (87.6 * mean * 100.0).round() / 100.0
        ),
        "{mean}: {v}"
    );
    assert_eq!(v["currency"], "EUR", "{v}");
}

/// A constant estimate in `/energy`: every hour since its device was added,
/// estimated, priced, named `constant`; on a part with no `onoff` (a
/// router) and on one with it (a lamp, counted all the time, not by its
/// time on); refused beside `off_watts`, and on a part with a meter.
#[tokio::test]
async fn constant_power_counts_every_hour_since_its_device_was_added() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", None)));
    c.module_devices(
        MODULE,
        vec![
            device("router", "router", &["temperature_measurement"]),
            device("lamp", "light", &["onoff"]),
            device("plug", "plug", &["onoff", "power_measurement", "energy_meter"]),
        ],
        true,
    );
    let [router, lamp, plug] = ["router", "lamp", "plug"].map(|x| id_of(c, x));
    let r = estimate(
        c,
        &sa,
        &router,
        json!({ "watts": 12, "constant": true, "off_watts": 2 }),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("/parts/main/estimate/off_watts")
        ),
        "{}",
        r.json
    );
    let r = estimate(c, &sa, &router, json!({ "watts": 12 })).await;
    assert_eq!(
        r.json["error"]["field"], "/parts/main/estimate",
        "by the time on it needs onoff: {}",
        r.json
    );
    let r = estimate(c, &sa, &plug, json!({ "watts": 5, "constant": true })).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/parts/main/estimate")),
        "{}",
        r.json
    );
    for (d, watts) in [(&router, 12), (&lamp, 5)] {
        let r = estimate(c, &sa, d, json!({ "watts": watts, "constant": true })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    // Both added at half past an hour three days ago.
    let now = now_ms();
    let added = now - now.rem_euclid(HOUR) - 3 * DAY + HOUR / 2;
    for d in [&router, &lamp] {
        lock(&c.model).devices.get_mut(d).unwrap().added = added;
    }
    let hour = added - HOUR / 2;
    let r = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!(
            "/energy?from={}&to={}",
            format_rfc3339(hour - 2 * HOUR),
            format_rfc3339(hour + 4 * HOUR)
        ),
        None,
        &[],
    )
    .await;
    let v = &r.json;
    assert_eq!(r.status, StatusCode::OK, "{v}");
    fits("EnergyUse", v);
    // 3.5 hours at 12 W and at 5 W.
    assert!(close(v["estimated_wh"].as_f64().unwrap(), 59.5), "{v}");
    assert!(close(v["measured_wh"].as_f64().unwrap(), 0.0), "{v}");
    let hours: Vec<f64> = v["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["estimated_wh"].as_f64().unwrap())
        .collect();
    assert_eq!(hours, vec![0.0, 0.0, 8.5, 17.0, 17.0, 17.0], "{v}");
    assert_eq!(
        v["parts"][0],
        json!({ "device": router, "part": "main", "wh": 42.0, "cost": 0.0105, "estimated": true, "role": "consumer", "watts": 12.0, "constant": true }),
        "{v}"
    );
    assert_eq!(v["parts"][1]["device"], lamp.as_str(), "{v}");
    assert!(close(v["parts"][1]["wh"].as_f64().unwrap(), 17.5), "{v}");
    assert_eq!(v["unmetered"], json!([]), "a constant lamp is estimated: {v}");
}

/// A load helper in `/energy`: estimated, never measured, from when it was
/// added; asked for alone, the same; it has no value, so no power now
/// counts it.
#[tokio::test]
async fn a_load_helper_is_counted_as_estimated_and_never_as_measured() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let fridge = load_helper(c, &sa, "Fridge", 40.0).await;
    let now = now_ms();
    let added = now - now.rem_euclid(HOUR) - DAY + HOUR / 2;
    lock(&c.model).devices.get_mut(&fridge).unwrap().added = added;
    let hour = added - HOUR / 2;
    let period = format!(
        "from={}&to={}",
        format_rfc3339(hour - HOUR),
        format_rfc3339(hour + 3 * HOUR)
    );
    for q in [period.clone(), format!("{period}&device={fridge}")] {
        let r = call(
            c,
            As::Cookie(&sa),
            None,
            "GET",
            &format!("/energy?{q}"),
            None,
            &[],
        )
        .await;
        let v = &r.json;
        fits("EnergyUse", v);
        assert!(close(v["estimated_wh"].as_f64().unwrap(), 100.0), "{q}: {v}");
        assert!(close(v["measured_wh"].as_f64().unwrap(), 0.0), "{q}: {v}");
        assert_eq!(
            v["parts"],
            json!([{ "device": fridge, "part": "main", "wh": 100.0, "estimated": true, "role": "consumer", "watts": 40.0, "constant": true }]),
            "{q}: {v}"
        );
    }
    let m = lock(&c.model);
    assert!(
        m.devices[&fridge]
            .info
            .parts
            .iter()
            .all(|p| p.capabilities.is_empty())
            && !m.value_ids.keys().any(|k| k.0 == fridge),
        "no power of its own"
    );
}

/// In a home whose day begins on a half hour (UTC+05:30), a constant
/// estimate and power when off count by the day's whole hours of UTC, the
/// hour across midnight in the day it starts in: the day and its hours add
/// up to each part's energy.
#[tokio::test]
async fn constant_power_and_power_when_off_count_by_the_whole_hours_in_a_half_hour_zone() {
    let h = home().await;
    let c = &h.core;
    zone(c, "Asia/Kolkata");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("router", "router", &["temperature_measurement"]),
            device("tv", "tv", &["onoff"]),
        ],
        true,
    );
    let [router, tv] = ["router", "tv"].map(|x| id_of(c, x));
    estimate(c, &sa, &router, json!({ "watts": 10, "constant": true })).await;
    estimate(c, &sa, &tv, json!({ "watts": 100, "off_watts": 4 })).await;
    let now = now_ms();
    for d in [&router, &tv] {
        lock(&c.model).devices.get_mut(d).unwrap().added = now - 20 * DAY;
    }
    let tz = TimeZone::named("Asia/Kolkata").unwrap();
    // The day before yesterday: always closed. Yesterday's last hour, the
    // one across local midnight, still runs until half an hour after it.
    let closed = tz.at_day_time(tz.local_day(now) - 2, 12 * 3600);
    let v = get(
        c,
        &sa,
        &format!("/energy?period=day&at={}", format_rfc3339(closed)),
    )
    .await;
    fits("EnergyUse", &v);
    assert_eq!(
        parse_rfc3339(v["from"].as_str().unwrap())
            .unwrap()
            .rem_euclid(HOUR),
        HOUR / 2,
        "{v}"
    );
    let wh_of = |d: &str| {
        v["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["device"] == d)
            .map(|p| f(p, "wh"))
            .unwrap()
    };
    assert!(close(wh_of(&router), 240.0) && close(wh_of(&tv), 96.0), "{v}");
    assert!(close(f(&v, "estimated_wh"), 336.0), "{v}");
    assert!(
        close(f(&v["days"][0], "estimated_wh"), 336.0),
        "the day holds every hour: {v}"
    );
    let hours: f64 = v["hours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| f(x, "estimated_wh"))
        .sum();
    assert!(close(hours, 336.0), "the hours hold every hour: {v}");
}

/// A constant estimate in each day of a past week, in a day that runs (up
/// to now, not after), and asked for its device alone.
#[tokio::test]
async fn constant_power_by_day_up_to_now_and_for_its_device() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    lock(&c.model)
        .tariffs
        .set("p_home", Some(super::tariffs::fixed(0.25, "EUR", Some(0.5))));
    c.module_devices(
        MODULE,
        vec![device("router", "router", &["temperature_measurement"])],
        true,
    );
    let router = id_of(c, "router");
    estimate(c, &sa, &router, json!({ "watts": 12, "constant": true })).await;
    let now = now_ms();
    lock(&c.model).devices.get_mut(&router).unwrap().added = now - 30 * DAY;
    let span = |v: &Json| {
        let t = |k: &str| parse_rfc3339(v[k].as_str().unwrap()).unwrap();
        (t("from"), t("to"))
    };

    let v = get(
        c,
        &sa,
        &format!("/energy?period=week&at={}", format_rfc3339(now - 8 * DAY)),
    )
    .await;
    let (from, to) = span(&v);
    let all = 12.0 * (to - from) as f64 / HOUR as f64;
    assert!(close(f(&v["parts"][0], "wh"), all), "{v}");
    let days: f64 = v["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| f(d, "estimated_wh"))
        .sum();
    assert_eq!(v["days"].as_array().map(Vec::len), Some(7), "{v}");
    assert!(close(days, all), "{v}");

    let before = now_ms();
    let v = get(c, &sa, "/energy?period=day").await;
    let after = now_ms();
    let (from, _) = span(&v);
    let wh = f(&v, "estimated_wh");
    let at = |t: i64| 12.0 * (t - from) as f64 / HOUR as f64;
    assert!(
        wh >= at(before) - 0.05 && wh <= at(after) + 0.05,
        "up to now: {wh} {v}"
    );
    let hours = v["hours"].as_array().unwrap();
    assert!(
        hours
            .iter()
            .all(|x| parse_rfc3339(x["start"].as_str().unwrap()).unwrap() <= after),
        "no hour after now: {v}"
    );
    let last = f(hours.last().unwrap(), "estimated_wh");
    assert!(last <= 12.0, "the hour that runs, up to now: {v}");

    let v = get(
        c,
        &sa,
        &format!(
            "/energy?period=day&at={}&device={router}",
            format_rfc3339(now - DAY)
        ),
    )
    .await;
    fits("EnergyUse", &v);
    let (from, to) = span(&v);
    assert_eq!(v["parts"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(v["parts"][0]["constant"], true, "{v}");
    assert!(
        close(f(&v, "estimated_wh"), 12.0 * (to - from) as f64 / HOUR as f64),
        "{v}"
    );
    assert!(
        v.get("fixed_cost").is_none(),
        "one device has no fixed charge: {v}"
    );
}

/// A meter of energy only: a night whose quietest run holds no energy (a
/// home battery covered it) gives the night's quietest run with energy.
#[tokio::test]
async fn a_meter_s_quiet_run_of_no_energy_is_passed_over() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::steady(c);
    let quiet = [40.0, 0.0, 45.0, 60.0, 55.0, 42.0, 48.0];
    // Night 1: 0 Wh from 01:00 to 04:00, 300 around it, so its quietest run
    // with energy is 100 W.
    nights(
        c,
        &w,
        value_of(c, &mains, "main", "energy_meter", "imported"),
        |night, local, _| {
            Some(match (quiet.get(night), local) {
                (Some(q), 1..=3) => (*q, 0),
                _ => (300.0, 0),
            })
        },
    )
    .await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(
        (v["source"].as_str(), v["method"].as_str()),
        (Some("meter"), Some("quiet_hours")),
        "{v}"
    );
    assert!(close(f(&v, "watts"), 48.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
}

/// A mains meter that says it measures power but whose power gave nothing in
/// the window is read by its energy's quiet hours, not by the devices.
#[tokio::test]
async fn a_meter_whose_power_gives_no_figure_is_read_by_its_quiet_hours() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("router", "router", &["temperature_measurement"]),
        ],
        true,
    );
    let [mains, router] = ["mains", "router"].map(|x| id_of(c, x));
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    estimate(c, &sa, &router, json!({ "watts": 12, "constant": true })).await;
    let w = Window::steady(c);
    nights(
        c,
        &w,
        value_of(c, &mains, "main", "energy_meter", "imported"),
        |_, local, _| Some((if (1..=3).contains(&local) { 30.0 } else { 300.0 }, 0)),
    )
    .await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(
        (v["source"].as_str(), v["method"].as_str()),
        (Some("meter"), Some("quiet_hours")),
        "{v}"
    );
    assert!(
        close(f(&v, "watts"), 30.0) && close(f(&v, "rest_watts"), 18.0),
        "{v}"
    );
}

/// A window long ago, across the night the clocks went back in London (25
/// October 2026, a day of 25 hours, one day): beyond the 10 days 5-minute
/// rows are kept, the hourly means stand for them.
#[tokio::test]
async fn a_window_across_a_clock_change_long_ago_from_hourly_means() {
    let h = home().await;
    let c = &h.core;
    zone(c, "Europe/London");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device(
            "mains",
            "energy_meter",
            &["power_measurement", "energy_meter"],
        )],
        true,
    );
    let mains = id_of(c, "mains");
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::asked(c, parse_rfc3339("2026-10-28T12:00:00Z").unwrap());
    assert_eq!(w.hours().len(), 7 * 24 + 1, "a day of 25 hours");
    let power = value_of(c, &mains, "main", "power_measurement", "power");
    let lows = [60.0, 61.0, 62.0, 66.0, 90.0, 95.0, 100.0];
    let first = w.tz.local_day(w.from());
    let rows: Vec<(i64, f64)> = w
        .hours()
        .into_iter()
        .map(|hour| {
            let k = (w.tz.local_day(hour) - first) as usize;
            (
                hour,
                if w.tz.civil(hour).hour == 3 {
                    lows[k]
                } else {
                    500.0
                },
            )
        })
        .collect();
    hourly_means(c, power, rows).await;
    // 5-minute rows of that time are no longer read.
    five_min(c, power, (0..7).map(|k| (w.at(k, 4), 1.0, 0)).collect()).await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(v["from"], "2026-10-20T23:00:00.000Z", "{v}");
    assert_eq!(v["to"], "2026-10-28T00:00:00.000Z", "{v}");
    assert_eq!(
        (v["source"].as_str(), v["method"].as_str()),
        (Some("meter"), Some("power")),
        "{v}"
    );
    assert!(close(f(&v, "watts"), 66.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
}

/// Quiet hours the night the clocks went back: its run across 02:00 twice is
/// one night's.
#[tokio::test]
async fn quiet_hours_on_the_night_the_clocks_go_back() {
    let h = home().await;
    let c = &h.core;
    zone(c, "Europe/London");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::asked(c, parse_rfc3339("2026-10-28T12:00:00Z").unwrap());
    let quiet = [40.0, 50.0, 45.0, 60.0, 20.0, 42.0, 48.0];
    // The night of 25 October: 02:00 summer time, 02:00 and 03:00 winter
    // time, at 20 Wh.
    let change = parse_rfc3339("2026-10-25T01:00:00Z").unwrap();
    nights(
        c,
        &w,
        value_of(c, &mains, "main", "energy_meter", "imported"),
        |night, local, hour| {
            Some(match (night, local) {
                (4, _) if (change..change + 3 * HOUR).contains(&hour) => (20.0, 0),
                (4, _) => (300.0, 0),
                (0..=6, 1..=3) => (quiet[night], 0),
                _ => (300.0, 0),
            })
        },
    )
    .await;
    let v = always_on(c, &sa, w.now).await;
    assert!(close(f(&v, "watts"), 45.0), "{v}");
    assert_eq!(v["days"], 7, "seven nights: {v}");
}

/// Quiet hours in a home whose hours begin on the half hour (UTC+05:30):
/// runs that start from 22:30 to 03:30, one from 04:30 not.
#[tokio::test]
async fn quiet_hours_in_a_half_hour_zone() {
    let h = home().await;
    let c = &h.core;
    zone(c, "Asia/Kolkata");
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("mains", "energy_meter", &["energy_meter"])],
        true,
    );
    let mains = id_of(c, "mains");
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::steady(c);
    let quiet = [40.0, 50.0, 45.0, 60.0, 55.0, 42.0, 48.0];
    nights(
        c,
        &w,
        value_of(c, &mains, "main", "energy_meter", "imported"),
        |night, local, _| {
            Some(match (quiet.get(night), local) {
                (Some(q), 0..=2) => (*q, 0),
                (_, 4..=6) => (1.0, 0),
                _ => (300.0, 0),
            })
        },
    )
    .await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(
        parse_rfc3339(v["from"].as_str().unwrap())
            .unwrap()
            .rem_euclid(HOUR),
        HOUR / 2,
        "{v}"
    );
    assert!(close(f(&v, "watts"), 48.0), "{v}");
    assert_eq!(v["days"], 7, "{v}");
}

/// The rows not written yet count, read from the history with the files':
/// a plug's power read in the window and not yet written, then written.
#[tokio::test]
async fn rows_not_written_yet_count() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("plug", "plug", &["onoff", "power_measurement"])],
        true,
    );
    let plug = id_of(c, "plug");
    let w = Window::of(c);
    for k in 0..7 {
        for (t, x) in [(0, 20.0 + k as f64), (5, 20.0 + k as f64), (10, 500.0)] {
            let r = proto::Reading::new(
                "plug",
                "main",
                "power_measurement",
                "power",
                homesm_base::Data::Number(x),
            )
            .at(w.at(k, 2) + t * homesm_base::time::MINUTE)
            .quality(homesm_base::Quality::Fresh);
            c.module_readings(MODULE, vec![r]);
        }
    }
    let power = value_of(c, &plug, "main", "power_measurement", "power");
    let stored = |c: &Arc<Core>| {
        let c = c.clone();
        async move {
            c.db.call(move |dbs| {
                dbs.stats
                    .query_row(
                        "SELECT count(*) FROM stat_5min WHERE value_id = ?1",
                        params![power],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(stored(c).await, 0, "nothing written yet");
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(named(&v), vec![part(&plug, 23.0, false, "power")], "{v}");
    c.flush(true).await;
    assert!(stored(c).await > 0, "written");
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(named(&v), vec![part(&plug, 23.0, false, "power")], "{v}");
}

/// A plug that measures power only and the energy-from-power helper that
/// counts it: the plug is named once, the helper not.
#[tokio::test]
async fn an_energy_from_power_helper_and_its_part_count_once() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![device("heater", "heater", &["onoff", "power_measurement"])],
        true,
    );
    let heater = id_of(c, "heater");
    let helper = crate::helpers::add(
        c,
        "p_home",
        "Heater energy",
        None,
        crate::helpers::Settings {
            kind: "energy".into(),
            inputs: Some(vec![crate::helpers::Input {
                device: heater.clone(),
                part: "main".into(),
                capability: "power_measurement".into(),
                value: "power".into(),
            }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let w = Window::of(c);
    daily_lows(
        c,
        &w,
        value_of(c, &heater, "main", "power_measurement", "power"),
        &[30.0; 7],
    )
    .await;
    nights(
        c,
        &w,
        value_of(c, &helper, "main", "energy_meter", "imported"),
        |_, _, _| Some((40.0, 0)),
    )
    .await;
    let v = always_on(c, &sa, w.now).await;
    assert_eq!(named(&v), vec![part(&heater, 30.0, false, "power")], "{v}");
    assert!(close(f(&v, "watts"), 30.0), "{v}");
}

/// A child's own room (Decision 27, the rule of rooms.rs): the plug in it is
/// named to her and to an administrator; to her brother it is a count, its
/// watts in his totals and out of the rest, which is the same for all.
#[tokio::test]
async fn a_part_in_a_childs_own_room_is_named_to_her_and_counted_for_her_brother() {
    let h = home().await;
    let c = &h.core;
    lock(&c.model).places.insert(
        "p_mia".into(),
        crate::model::Place {
            id: "p_mia".into(),
            name: "Mia's room".into(),
            kind: "room".into(),
            parent: Some("p_home".into()),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
    let amy = person(c, "amy", Rights::administrator()).await;
    let child = |own: Option<&str>| Rights {
        home: Right::Control,
        places: own.map(|p| (p.to_owned(), Right::Control)).into_iter().collect(),
        ..Rights::default()
    };
    let mia = person(c, "mia", child(Some("p_mia"))).await;
    let leo = person(c, "leo", child(None)).await;
    crate::groups::settle(c).await.unwrap();
    assert!(crate::presence::lives_here(&lock(&c.model), "p_home", &mia));
    let sa = session(c, &amy);
    c.module_devices(
        MODULE,
        vec![
            device("mains", "energy_meter", &["power_measurement", "energy_meter"]),
            device("fridge", "plug", &["onoff", "power_measurement"]),
            device("nightlight", "plug", &["onoff", "power_measurement"]),
        ],
        true,
    );
    let [mains, fridge, nightlight] = ["mains", "fridge", "nightlight"].map(|x| id_of(c, x));
    lock(&c.model).devices.get_mut(&nightlight).unwrap().place = Some("p_mia".into());
    lock(&c.model).devices.get_mut(&fridge).unwrap().place = Some("p_hall".into());
    patch(
        c,
        &sa,
        &mains,
        json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
    )
    .await;
    let w = Window::of(c);
    for (d, low) in [(&mains, 100.0), (&fridge, 30.0), (&nightlight, 5.0)] {
        daily_lows(
            c,
            &w,
            value_of(c, d, "main", "power_measurement", "power"),
            &[low; 7],
        )
        .await;
    }
    let both = vec![
        part(&fridge, 30.0, false, "power"),
        part(&nightlight, 5.0, false, "power"),
    ];
    for who in [&amy, &mia] {
        let v = always_on(c, &session(c, who), w.now).await;
        assert_eq!(named(&v), both, "{who}: {v}");
        assert_eq!(v["hidden_parts"], 0, "{who}: {v}");
        assert!(close(f(&v, "rest_watts"), 65.0), "{who}: {v}");
    }
    let sl = session(c, &leo);
    let v = always_on(c, &sl, w.now).await;
    assert_eq!(named(&v), vec![part(&fridge, 30.0, false, "power")], "{v}");
    assert!(!v.to_string().contains(nightlight.as_str()), "{v}");
    assert_eq!(v["hidden_parts"], 1, "{v}");
    assert!(
        close(f(&v, "watts"), 100.0) && close(f(&v, "rest_watts"), 65.0),
        "the same rest: {v}"
    );
    // Without a meter of the whole home, his total holds the night light.
    patch(c, &sa, &mains, json!({ "parts": { "main": { "energy": null } } })).await;
    let v = always_on(c, &sl, w.now).await;
    assert_eq!(v["source"], "parts", "{v}");
    assert!(
        close(f(&v, "watts"), 135.0) && close(f(&v, "measured_watts"), 135.0),
        "{v}"
    );
    assert_eq!(v["hidden_parts"], 1, "{v}");
    assert_eq!(named(&v).len(), 2, "the mains meter and the fridge: {v}");
}

/// A home with solar or a battery (or a part waiting for that question,
/// by the roles): the grid meter's lows are not the home's, so always on comes
/// from the parts; the grid part has no figure of its own among them.
#[tokio::test]
async fn with_solar_or_a_battery_the_grid_meter_is_not_the_home_s() {
    for (kind, caps) in [
        ("solar_inverter", &["power_measurement", "energy_meter"][..]),
        ("home_battery", &["power_measurement", "energy_storage"][..]),
    ] {
        let h = home().await;
        let c = &h.core;
        let amy = person(c, "amy", Rights::administrator()).await;
        let sa = session(c, &amy);
        c.module_devices(
            MODULE,
            vec![
                device("mains", "grid_meter", &["power_measurement", "energy_meter"]),
                device("fridge", "plug", &["onoff", "power_measurement"]),
                device("other", kind, caps),
            ],
            true,
        );
        let [mains, fridge, other] = ["mains", "fridge", "other"].map(|x| id_of(c, x));
        let r = patch(
            c,
            &sa,
            &mains,
            json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let w = Window::of(c);
        daily_lows(
            c,
            &w,
            value_of(c, &mains, "main", "power_measurement", "power"),
            &[100.0; 7],
        )
        .await;
        daily_lows(
            c,
            &w,
            value_of(c, &fridge, "main", "power_measurement", "power"),
            &[30.0; 7],
        )
        .await;
        daily_lows(
            c,
            &w,
            value_of(c, &other, "main", "power_measurement", "power"),
            &[0.0; 7],
        )
        .await;
        let v = always_on(c, &sa, w.now).await;
        assert_eq!(v["source"], "parts", "{kind}: {v}");
        assert!(close(f(&v, "watts"), 30.0), "{kind}: {v}");
        assert_eq!(
            named(&v),
            vec![part(&fridge, 30.0, false, "power")],
            "{kind}: {v}"
        );
    }
}

/// (Review B.5) Only the top-level consumers and chargers count: a plug
/// inside its circuit counts in the circuit, an excluded part nowhere.
#[tokio::test]
async fn only_top_level_consumers_count() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = &["onoff", "power_measurement", "energy_meter"][..];
    c.module_devices(
        MODULE,
        vec![
            device("circ", "plug", meter),
            device("plug", "plug", meter),
            device("ex", "plug", meter),
        ],
        true,
    );
    let [circ, plug, ex] = ["circ", "plug", "ex"].map(|x| id_of(c, x));
    let energy = |e: Json| json!({ "parts": { "main": { "energy": e } } });
    let r = patch(
        c,
        &sa,
        &plug,
        energy(json!({ "parent": { "device": circ, "part": "main" } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = patch(c, &sa, &ex, energy(json!({ "excluded": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let w = Window::of(c);
    let pw = |d: &str| value_of(c, d, "main", "power_measurement", "power");
    daily_lows(c, &w, pw(&circ), &[30.0; 7]).await;
    daily_lows(c, &w, pw(&plug), &[20.0; 7]).await;
    daily_lows(c, &w, pw(&ex), &[50.0; 7]).await;
    let v = always_on(c, &sa, w.now).await;
    assert!(close(v["measured_watts"].as_f64().unwrap_or(0.0), 30.0), "{v}");
    assert_eq!(named(&v), vec![part(&circ, 30.0, false, "power")], "{v}");
}

/// (Review nit 7) The home's figure goes to anyone who may see a grid part,
/// as `GET /energy` gives the home's figures: one of two grid meters is
/// enough.
#[tokio::test]
async fn one_grid_part_seen_gives_the_homes_figure() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let meter = &["power_measurement", "energy_meter"][..];
    c.module_devices(
        MODULE,
        vec![
            device("l1", "energy_meter", meter),
            device("l2", "energy_meter", meter),
        ],
        true,
    );
    let [l1, l2] = ["l1", "l2"].map(|x| id_of(c, x));
    for d in [&l1, &l2] {
        let r = patch(
            c,
            &sa,
            d,
            json!({ "parts": { "main": { "energy": { "role": "grid" } } } }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    }
    let w = Window::of(c);
    let pw = |d: &str| value_of(c, d, "main", "power_measurement", "power");
    daily_lows(c, &w, pw(&l1), &[40.0; 7]).await;
    daily_lows(c, &w, pw(&l2), &[60.0; 7]).await;
    let bo = person(
        c,
        "bo",
        Rights {
            devices: [(l1.clone(), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let v = always_on(c, &session(c, &bo), w.now).await;
    assert_eq!(v["source"], "meter", "{v}");
}
