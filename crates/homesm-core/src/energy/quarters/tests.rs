//! Costs from quarter-hour prices and the grid's low-carbon share, through
//! the API as the program serves it: a quarter hour's price applied to its
//! quarter hour's energy, a time-of-use band at half past, an hour older
//! than the 5-minute rows, an hour of one price; a share missing said, the
//! kind that covers more of what was drawn, the quarter hours of a share,
//! who sees it; the share now for the live topic; and what a month's answer
//! of 30 meters holds, measured by a counting allocator as the bench's probe
//! counts (tools/chat-bench/probe).

use axum::http::StatusCode;
use homesm_base::time::{DAY, HOUR, MINUTE, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, Part, PartCapability, Reading};
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::core::Core;
use crate::energy::tariffs::{self, Band, Days, Price};
use crate::model::{FIRST_HOME, Right, Rights};

const MODULE: &str = "zigbee";

fn device(id: &str, kind: &str, part: &str, caps: Vec<PartCapability>) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![Part::new(part, caps)],
    )
    .kind(kind)
    .model("Test")
}

/// A plug that counts its energy.
fn meter(id: &str) -> proto::Device {
    device(
        id,
        "plug",
        "main",
        ["onoff", "power_measurement", "energy_meter"]
            .iter()
            .map(|c| PartCapability::new(c))
            .collect(),
    )
}

/// A device that gives the electricity price now, as the online module's
/// part `now`.
fn price_device(id: &str) -> proto::Device {
    device(
        id,
        "power_grid",
        "now",
        vec![PartCapability::new("electricity_price").with_values(&["starts", "currency"])],
    )
}

/// A device that gives the grid's shares of `kinds`.
fn mix_device(id: &str, kinds: &[&str]) -> proto::Device {
    device(
        id,
        "power_grid",
        "main",
        vec![PartCapability::new("grid_mix").with_values(kinds)],
    )
}

fn reading(id: &str, part: &str, cap: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, part, cap, value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

/// A meter's energy counter at `t`.
fn counter(id: &str, wh: f64, t: i64) -> Reading {
    reading(id, "main", "energy_meter", "imported", wh, t)
}

fn price(id: &str, x: f64, t: i64) -> Reading {
    reading(id, "now", "electricity_price", "price", x, t)
}

fn share(id: &str, kind: &str, x: f64, t: i64) -> Reading {
    reading(id, "main", "grid_mix", kind, x, t)
}

fn at(s: &str) -> i64 {
    homesm_base::time::parse_rfc3339(s).unwrap_or_default()
}

fn id_of(c: &Core, mdev: &str) -> String {
    crate::core::lock(&c.model)
        .device_id_for(MODULE, mdev)
        .cloned()
        .unwrap_or_default()
}

/// The number of a device's value.
fn value_of(c: &Core, device: &str, part: &str, cap: &str, value: &str) -> i64 {
    let key = (
        device.to_owned(),
        part.to_owned(),
        cap.to_owned(),
        value.to_owned(),
    );
    crate::core::lock(&c.model).value_id(&key).0
}

/// The start of the whole hour of UTC `hours` hours before the one now.
fn hours_ago(hours: i64) -> i64 {
    let n = now_ms();
    n - n.rem_euclid(HOUR) - hours * HOUR
}

fn period(from: i64, to: i64) -> String {
    format!(
        "from={}&to={}",
        homesm_base::time::format_rfc3339(from),
        homesm_base::time::format_rfc3339(to)
    )
}

async fn energy_of(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

fn n(v: &Json, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(f64::NAN)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// The answer fits `EnergyUse` in the contract.
fn fits(v: &Json) {
    let root: Json =
        serde_saphyr::from_str(include_str!("../../../../../contracts/api/openapi.yaml")).unwrap();
    let mut problems = Vec::new();
    super::super::tests::conforms(
        &root["components"]["schemas"]["EnergyUse"],
        v,
        &root,
        "",
        &mut problems,
    );
    assert!(problems.is_empty(), "{problems:#?}\n{v}");
}

/// The first home's tariff: the device's price now, at `fallback` for an
/// hour it gave none.
fn by_device(c: &Core, device: &str) {
    crate::core::lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::device(device, 0.3, "EUR", None)));
}

/// The price device's price now at each quarter hour of the hour `h`.
fn quarter_prices(id: &str, h: i64, q: [f64; 4]) -> Vec<Reading> {
    (0..4).map(|i| price(id, q[i], h + i as i64 * QUARTER)).collect()
}

/// Deletes a value's 5-minute rows of the hour that starts at `h`, as the
/// hourly purge does once they are older than they are kept.
async fn prune(c: &Arc<Core>, value: i64, h: i64) {
    c.db.call(move |dbs| {
        dbs.stats
            .execute(
                "DELETE FROM stat_5min WHERE value_id = ?1 AND start >= ?2 AND start < ?3",
                params![value, h, h + HOUR],
            )
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
}

/// A part that used 1 kWh from 10:00 to 10:15 and nothing in the hour after,
/// at 0.10 then 0.40 for the hour's three other quarter hours: 0.10, not the
/// hour's mean 0.325, and the hour is counted; its energy stays the hour's.
/// Without its 5-minute rows the hour costs its mean again.
#[tokio::test]
async fn a_quarter_hour_price_prices_its_quarter_hour_s_energy() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("plug"), price_device("prices")], true);
    by_device(c, &id_of(c, "prices"));
    let h0 = hours_ago(30);
    c.module_readings(MODULE, quarter_prices("prices", h0, [0.10, 0.40, 0.40, 0.40]));
    c.module_readings(
        MODULE,
        vec![
            counter("plug", 1000.0, h0 - 2 * MINUTE),
            counter("plug", 2000.0, h0 + 14 * MINUTE),
            counter("plug", 2000.0, h0 + 50 * MINUTE),
            counter("plug", 2000.0, h0 + 70 * MINUTE),
        ],
    );
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    fits(&a);
    assert!(close(n(&a, "measured_wh"), 1000.0), "{a}");
    assert!(close(n(&a, "energy_cost"), 0.1), "{a}");
    assert!(close(n(&a["parts"][0], "cost"), 0.1), "{a}");
    assert_eq!(a["quarter_priced_hours"], 1, "{a}");
    assert_eq!(a["price"], "hourly", "{a}");

    let plug = value_of(c, &id_of(c, "plug"), "main", "energy_meter", "imported");
    prune(c, plug, h0).await;
    let a = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    assert!(close(n(&a, "energy_cost"), 0.325), "the hour's mean: {a}");
    assert!(a.get("quarter_priced_hours").is_none(), "{a}");
}

/// A time-of-use band from 06:30: an hour from 06:00 with 300 Wh in each of
/// its first two quarter hours (0.10) and 200 Wh in each of the last two
/// (0.30) costs 0.18 by its quarter hours; without its 5-minute rows, 0.20,
/// its mean as before.
#[tokio::test]
async fn a_time_of_use_band_at_half_past_prices_by_quarter_hours() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    crate::core::lock(&c.model).meta.tz = TimeZone::utc();
    let band = |from, to, per_unit| Band {
        days: Days::EveryDay,
        from,
        to,
        per_unit,
    };
    crate::core::lock(&c.model).tariffs.set(
        FIRST_HOME,
        Some(tariffs::one(
            Price::TimeOfUse {
                bands: vec![band(0, 26, 0.1), band(26, 96, 0.3)],
                holidays_as_weekend: false,
            },
            "EUR",
            None,
        )),
    );
    c.module_devices(MODULE, vec![meter("plug")], true);
    let n0 = now_ms();
    let h0 = n0 - n0.rem_euclid(DAY) - 2 * DAY + 6 * HOUR;
    c.module_readings(
        MODULE,
        [
            (1000.0, -MINUTE),
            (1300.0, 14 * MINUTE),
            (1600.0, 29 * MINUTE),
            (1800.0, 44 * MINUTE),
            (2000.0, 59 * MINUTE),
            (2000.0, 75 * MINUTE),
        ]
        .into_iter()
        .map(|(wh, t)| counter("plug", wh, h0 + t))
        .collect(),
    );
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    fits(&a);
    assert_eq!(a["price"], "time_of_use", "{a}");
    assert!(close(n(&a, "measured_wh"), 1000.0), "{a}");
    assert!(close(n(&a, "energy_cost"), 0.18), "{a}");
    assert_eq!(a["quarter_priced_hours"], 1, "{a}");

    let plug = value_of(c, &id_of(c, "plug"), "main", "energy_meter", "imported");
    prune(c, plug, h0).await;
    let a = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    assert!(close(n(&a, "energy_cost"), 0.2), "{a}");
    assert!(a.get("quarter_priced_hours").is_none(), "{a}");
}

/// The same hour of a quarter hour's kWh at 0.10 then 0.40, 11 days ago and
/// yesterday: the old one is beyond the 5-minute keep time and costs the
/// hour's price (0.325) whether its rows are still there or the hourly purge
/// took them, and only yesterday's is counted.
#[tokio::test]
async fn an_hour_past_the_five_minute_keep_time_costs_the_hour_s_price() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("plug"), price_device("prices")], true);
    by_device(c, &id_of(c, "prices"));
    let (old, recent) = (hours_ago(11 * 24), hours_ago(30));
    let mut wh = 1000.0;
    for h0 in [old, recent] {
        c.module_readings(MODULE, quarter_prices("prices", h0, [0.10, 0.40, 0.40, 0.40]));
        c.module_readings(
            MODULE,
            vec![
                counter("plug", wh, h0 - 2 * MINUTE),
                counter("plug", wh + 1000.0, h0 + 14 * MINUTE),
                counter("plug", wh + 1000.0, h0 + 70 * MINUTE),
            ],
        );
        wh += 1000.0;
    }
    c.flush(true).await;
    let plug = value_of(c, &id_of(c, "plug"), "main", "energy_meter", "imported");
    let kept: i64 =
        c.db.call(move |dbs| {
            dbs.stats
                .query_row(
                    "SELECT count(*) FROM stat_5min WHERE value_id = ?1 AND start < ?2",
                    params![plug, recent - DAY],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(kept > 0, "the old hour's 5-minute rows are still there");
    let both = period(old, recent + HOUR);
    for purged in [false, true] {
        if purged {
            crate::purge_stat_5min(c, now_ms() - crate::KEEP_HISTORY_MS).await;
        }
        let a = energy_of(c, &sa, &both).await;
        fits(&a);
        assert!(close(n(&a, "measured_wh"), 2000.0), "{a}");
        assert!(close(n(&a, "energy_cost"), 0.325 + 0.1), "purged {purged}: {a}");
        assert_eq!(a["quarter_priced_hours"], 1, "purged {purged}: {a}");
    }
}

/// An hour whose four quarter hours share one price (0.20) costs exactly what
/// it costs by the hour, with its 5-minute rows or without, and is not
/// counted; the hour after, of different prices, is.
#[tokio::test]
async fn the_quarter_hours_of_an_hour_of_one_price_add_to_its_cost_exactly() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![meter("plug"), price_device("prices")], true);
    by_device(c, &id_of(c, "prices"));
    let h0 = hours_ago(30);
    c.module_readings(MODULE, quarter_prices("prices", h0, [0.2; 4]));
    c.module_readings(
        MODULE,
        quarter_prices("prices", h0 + HOUR, [0.10, 0.40, 0.40, 0.40]),
    );
    c.module_readings(
        MODULE,
        [
            (1000.0, -2 * MINUTE),
            (1600.0, 14 * MINUTE),
            (1700.0, 29 * MINUTE),
            (2000.0, 55 * MINUTE),
            (3000.0, HOUR + 14 * MINUTE),
            (3000.0, HOUR + 70 * MINUTE),
        ]
        .into_iter()
        .map(|(wh, t)| counter("plug", wh, h0 + t))
        .collect(),
    );
    c.flush(true).await;
    let one = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    assert!(close(n(&one, "measured_wh"), 1000.0), "{one}");
    assert_eq!(n(&one, "energy_cost"), 0.2, "{one}");
    assert!(one.get("quarter_priced_hours").is_none(), "{one}");
    let both = energy_of(c, &sa, &period(h0, h0 + 2 * HOUR)).await;
    assert!(close(n(&both, "energy_cost"), 0.3), "{both}");
    assert_eq!(both["quarter_priced_hours"], 1, "{both}");

    let plug = value_of(c, &id_of(c, "plug"), "main", "energy_meter", "imported");
    prune(c, plug, h0).await;
    let without = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    assert_eq!(
        (&without["energy_cost"], &without["parts"]),
        (&one["energy_cost"], &one["parts"]),
        "the same with its rows and without"
    );
}

/// What the cost of a part's hour by its quarter hours holds: the energy its
/// rows hold at their quarter hours' prices (one without a price at the
/// hour's), the rest at the hour's price, and an hour that holds less than
/// its rows (a cut hour) their prices in proportion; an hour not folded is
/// priced as a whole.
#[test]
fn an_hour_s_cost_by_its_quarter_hours() {
    let mut r = Read::default();
    // 1 kWh in all: 600 Wh at 0.1 and 200 Wh at 0.4 with prices of their own,
    // 200 Wh in a quarter hour without one.
    r.costs.insert(
        7,
        vec![Folded {
            hour: HOUR,
            cost: 0.6 * 0.1 + 0.2 * 0.4,
            priced: 800.0,
            rows: 1000.0,
        }],
    );
    let hour_price = 0.25;
    let whole = 0.06 + 0.08 + 0.2 * hour_price;
    assert!(close(r.cost(Some(7), HOUR, 1000.0, hour_price).unwrap(), whole));
    // 300 Wh more than the rows hold, at the hour's price.
    assert!(close(
        r.cost(Some(7), HOUR, 1300.0, hour_price).unwrap(),
        whole + 0.3 * hour_price
    ));
    // A quarter of the hour, before a cut: a quarter of its cost.
    assert!(close(
        r.cost(Some(7), HOUR, 250.0, hour_price).unwrap(),
        whole / 4.0
    ));
    assert_eq!(r.cost(Some(7), 2 * HOUR, 1000.0, hour_price), None);
    assert_eq!(r.cost(Some(8), HOUR, 1000.0, hour_price), None);
    assert_eq!(r.cost(None, HOUR, 1000.0, hour_price), None);
    // Quarter hours differ only by the ones known.
    assert!(differ(&[Some(0.1), Some(0.4), None, None]));
    assert!(!differ(&[Some(0.2), None, Some(0.2), Some(0.2)]));
    assert!(!differ(&[None, Some(0.2), None, None]));
    assert!(!differ(&[None; 4]));
}

/// A home with a grid meter (`mains`) and the grid's share devices; the
/// meter draws `wh[i]` in the hour `h0 + i` (a reading at half past each).
async fn mains_home(devices: Vec<proto::Device>) -> (crate::api::tests::Home, String) {
    let h = home().await;
    let c = h.core.clone();
    let amy = person(&c, "amy", Rights::administrator()).await;
    let sa = session(&c, &amy);
    let mut list = vec![device(
        "mains",
        "energy_meter",
        "main",
        ["power_measurement", "energy_meter"]
            .iter()
            .map(|c| PartCapability::new(c))
            .collect(),
    )];
    list.extend(devices);
    c.module_devices(MODULE, list, true);
    let r = call(
        &c,
        As::Cookie(&sa),
        None,
        "PATCH",
        &format!("/devices/{}", id_of(&c, "mains")),
        Some(json!({ "parts": { "main": { "energy": { "role": "grid" } } } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    (h, sa)
}

/// The mains meter's readings: `wh[i]` drawn in the hour `h0 + i`.
fn drawn(h0: i64, wh: &[f64]) -> Vec<Reading> {
    let mut total = 10_000.0;
    let mut out = vec![counter("mains", total, h0 - 30 * MINUTE)];
    for (i, w) in wh.iter().enumerate() {
        total += w;
        out.push(counter("mains", total, h0 + i as i64 * HOUR + 30 * MINUTE));
    }
    out
}

/// Energy drawn in 10 hours (100 to 1000 Wh) and a fossil-free share in the
/// first 7: `hours_missing` 3 and the share the drawn-weighted mean of the
/// 7, never a 0 for the others.
#[tokio::test]
async fn a_missing_share_is_said_never_counted_as_zero() {
    let (h, sa) = mains_home(vec![mix_device("em", &["fossil_free"])]).await;
    let c = &h.core;
    let h0 = at("2026-10-13T00:00:00Z");
    let wh: Vec<f64> = (1..=10).map(|i| 100.0 * f64::from(i)).collect();
    c.module_readings(MODULE, drawn(h0, &wh));
    let shares: Vec<f64> = (0..7).map(|i| 40.0 + 5.0 * f64::from(i)).collect();
    c.module_readings(
        MODULE,
        shares
            .iter()
            .enumerate()
            .map(|(i, s)| share("em", "fossil_free", *s, h0 + i as i64 * HOUR + 10 * MINUTE))
            .collect(),
    );
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + 10 * HOUR)).await;
    fits(&a);
    assert!(close(n(&a["grid"], "drawn_wh"), 5500.0), "{a}");
    let l = &a["grid"]["low_carbon"];
    assert_eq!(l["kind"], "fossil_free", "{a}");
    assert_eq!(l["source"], id_of(c, "em"), "{a}");
    assert_eq!(l["hours_missing"], 3, "{a}");
    let weighed: f64 = wh.iter().zip(&shares).map(|(w, s)| w * s).sum::<f64>() / wh[..7].iter().sum::<f64>();
    assert!(
        close(n(l, "share"), (weighed * 10.0).round() / 10.0),
        "{weighed}: {a}"
    );
}

/// Fossil-free in 3 hours and renewable in 6: renewable covers more of what
/// was drawn and is the period's; over the 3 hours both cover the same and
/// fossil-free is taken; a home with no share device has none, its grid
/// still given.
#[tokio::test]
async fn the_kind_that_covers_more_drawn_energy_is_the_period_s() {
    let (h, sa) = mains_home(Vec::new()).await;
    let c = &h.core;
    let h0 = at("2026-10-13T00:00:00Z");
    c.module_readings(MODULE, drawn(h0, &[100.0; 6]));
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + 6 * HOUR)).await;
    assert!(close(n(&a["grid"], "drawn_wh"), 600.0), "{a}");
    assert!(a["grid"].get("low_carbon").is_none(), "no share device: {a}");

    c.module_devices(
        MODULE,
        vec![
            mix_device("ff", &["fossil_free"]),
            mix_device("re", &["renewable"]),
        ],
        false,
    );
    let mut list = Vec::new();
    for i in 0..6 {
        let t = h0 + i * HOUR + 10 * MINUTE;
        if i < 3 {
            list.push(share("ff", "fossil_free", 70.0, t));
        }
        list.push(share("re", "renewable", 40.0, t));
    }
    c.module_readings(MODULE, list);
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + 6 * HOUR)).await;
    fits(&a);
    let l = &a["grid"]["low_carbon"];
    assert_eq!(
        (&l["kind"], &l["source"], &l["hours_missing"]),
        (&json!("renewable"), &json!(id_of(c, "re")), &json!(0)),
        "{a}"
    );
    assert!(close(n(l, "share"), 40.0), "{a}");
    let a = energy_of(c, &sa, &period(h0, h0 + 3 * HOUR)).await;
    let l = &a["grid"]["low_carbon"];
    assert_eq!(
        (&l["kind"], &l["source"]),
        (&json!("fossil_free"), &json!(id_of(c, "ff"))),
        "a tie: {a}"
    );
    assert!(close(n(l, "share"), 70.0), "{a}");
}

/// Within the 5-minute keep time, an hour the grid drew 1 kWh in its first
/// quarter hour alone, while the share was 80 % then 20 % for its three
/// other quarter hours: 80 %, not the hour's mean of 35 %. An hour beyond
/// it takes the hour's mean.
#[tokio::test]
async fn the_share_is_weighed_by_quarter_hours_where_both_are_kept() {
    let (h, sa) = mains_home(vec![mix_device("ec", &["renewable"])]).await;
    let c = &h.core;
    let (old, recent) = (hours_ago(11 * 24), hours_ago(30));
    let mut total = 10_000.0;
    for h0 in [old, recent] {
        let q: Vec<Reading> = [80.0, 20.0, 20.0, 20.0]
            .iter()
            .enumerate()
            .map(|(i, x)| share("ec", "renewable", *x, h0 + i as i64 * QUARTER))
            .collect();
        c.module_readings(MODULE, q);
        c.module_readings(
            MODULE,
            vec![
                counter("mains", total, h0 - 2 * MINUTE),
                counter("mains", total + 1000.0, h0 + 14 * MINUTE),
                counter("mains", total + 1000.0, h0 + 70 * MINUTE),
            ],
        );
        total += 1000.0;
    }
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(recent, recent + HOUR)).await;
    fits(&a);
    assert!(close(n(&a["grid"]["low_carbon"], "share"), 80.0), "{a}");
    let a = energy_of(c, &sa, &period(old, old + HOUR)).await;
    assert!(close(n(&a["grid"]["low_carbon"], "share"), 35.0), "{a}");
}

/// A person who sees the plug and not the grid meter gets no `grid`, so no
/// low-carbon share, and no figure of it anywhere in the answer.
#[tokio::test]
async fn someone_who_may_not_see_the_grid_part_gets_no_share() {
    let (h, sa) = mains_home(vec![mix_device("em", &["fossil_free"]), meter("plug")]).await;
    let c = &h.core;
    let h0 = at("2026-10-13T00:00:00Z");
    c.module_readings(MODULE, drawn(h0, &[100.0, 200.0]));
    c.module_readings(
        MODULE,
        vec![
            share("em", "fossil_free", 50.0, h0 + 10 * MINUTE),
            counter("plug", 0.0, h0),
            counter("plug", 50.0, h0 + 40 * MINUTE),
        ],
    );
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + 2 * HOUR)).await;
    assert!(a["grid"]["low_carbon"].is_object(), "{a}");
    let bo = person(
        c,
        "bo",
        Rights {
            home: Right::None,
            devices: [(id_of(c, "plug"), Right::Control), (id_of(c, "em"), Right::See)].into(),
            ..Rights::default()
        },
    )
    .await;
    let sb = session(c, &bo);
    let a = energy_of(c, &sb, &period(h0, h0 + 2 * HOUR)).await;
    fits(&a);
    assert!(a.get("grid").is_none(), "{a}");
    assert!(!a.to_string().contains("low_carbon"), "{a}");
    assert_eq!(a["parts"].as_array().map(Vec::len), Some(1), "{a}");
}

/// The share now: the fossil-free one while it is fresh, else the renewable
/// one, null when neither is known (stale past its device's freshness, or
/// unknown), and null with no share device.
#[tokio::test]
async fn the_share_now_is_the_fresh_one() {
    let h = home().await;
    let c = &h.core;
    let now_of = |c: &Core| low_carbon::now(&crate::core::lock(&c.model));
    assert_eq!(now_of(c), Json::Null, "no share device");
    c.module_devices(
        MODULE,
        vec![
            mix_device("em", &["fossil_free", "renewable"]),
            mix_device("prices", &["renewable"]),
        ],
        true,
    );
    let t = now_ms();
    let em = id_of(c, "em");
    // The device of a kind is the first by id: which of the two that is
    // depends on the ids the core made.
    let renewable_from = if em < id_of(c, "prices") { "em" } else { "prices" };
    c.module_readings(
        MODULE,
        vec![
            share("em", "fossil_free", 62.0, t),
            share("em", "renewable", 31.0, t),
            share("prices", "renewable", 27.0, t),
        ],
    );
    assert_eq!(
        now_of(c),
        json!({ "share": 62.0, "kind": "fossil_free", "source": em }),
        "fossil-free first"
    );
    let gone = |id: &str, kind: &str, q: Quality| {
        Reading::new(id, "main", "grid_mix", kind, Data::Number(62.0))
            .at(t + 1000)
            .quality(q)
    };
    c.module_readings(MODULE, vec![gone("em", "fossil_free", Quality::Stale)]);
    let want = if renewable_from == "em" { 31.0 } else { 27.0 };
    assert_eq!(
        now_of(c),
        json!({ "share": want, "kind": "renewable", "source": id_of(c, renewable_from) }),
        "a stale fossil-free share is not known now"
    );
    c.module_readings(
        MODULE,
        vec![
            gone(renewable_from, "renewable", Quality::Stale),
            Reading::new("em", "main", "grid_mix", "fossil_free", Data::Null)
                .at(t + 2000)
                .quality(Quality::Unknown),
        ],
    );
    assert_eq!(now_of(c), Json::Null, "neither known");
}

// ------------------------------------------------------------------ memory

/// A global allocator that counts the bytes Rust holds, as the bench's probe
/// does (tools/chat-bench/probe/alloc.rs), but only of the threads that ask
/// to be counted, so that the other tests running beside this one are not:
/// the test's own thread and the database thread of its core.
#[allow(unsafe_code)]
pub(crate) mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

    pub struct Counting;

    static LIVE: AtomicIsize = AtomicIsize::new(0);
    static PEAK: AtomicIsize = AtomicIsize::new(0);
    thread_local! {
        static COUNTED: Cell<bool> = const { Cell::new(false) };
    }

    fn counted() -> bool {
        COUNTED.try_with(Cell::get).unwrap_or(false)
    }

    fn took(n: usize) {
        let n = isize::try_from(n).unwrap_or(isize::MAX);
        let now = LIVE.fetch_add(n, Relaxed) + n;
        PEAK.fetch_max(now, Relaxed);
    }

    fn gave(n: usize) {
        LIVE.fetch_sub(isize::try_from(n).unwrap_or(isize::MAX), Relaxed);
    }

    // SAFETY: each call is the system allocator's with the same arguments;
    // the counts beside them touch no memory of the block.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() && counted() {
                took(l.size());
            }
            p
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc_zeroed(l) };
            if !p.is_null() && counted() {
                took(l.size());
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            unsafe { System.dealloc(p, l) };
            if counted() {
                gave(l.size());
            }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
            let q = unsafe { System.realloc(p, l, size) };
            if !q.is_null() && counted() {
                if size >= l.size() {
                    took(size - l.size());
                } else {
                    gave(l.size() - size);
                }
            }
            q
        }
    }

    /// Counts this thread's blocks, or no longer.
    pub fn here(on: bool) {
        COUNTED.with(|c| c.set(on));
    }

    /// Whether this thread's blocks are counted: a thread the measured
    /// work hands its part to is counted alike (energy/days.rs).
    pub fn on() -> bool {
        counted()
    }

    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// One measure at a time in the test program: the counts are the
    /// program's, so two measures side by side would count each other's
    /// blocks. Held for the whole test.
    pub fn one() -> std::sync::MutexGuard<'static, ()> {
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A measure from now: nothing held, no peak.
    pub fn start() {
        LIVE.store(0, Relaxed);
        PEAK.store(0, Relaxed);
    }

    /// The most bytes held at once since [`start`].
    pub fn peak() -> isize {
        PEAK.load(Relaxed)
    }
}

#[global_allocator]
static COUNTING: counting::Counting = counting::Counting;

/// The peak of the bytes Rust holds on the test's thread and the database
/// thread while `GET /energy` answers `q`, after one answer to warm what is
/// kept between answers (prepared statements).
pub(crate) async fn peak_of(c: &Arc<Core>, sa: &str, q: &str) -> (isize, Json) {
    energy_of(c, sa, q).await;
    c.db.call(|_| {
        counting::here(true);
        Ok(())
    })
    .await
    .unwrap();
    counting::here(true);
    counting::start();
    let a = energy_of(c, sa, q).await;
    let peak = counting::peak();
    counting::here(false);
    c.db.call(|_| {
        counting::here(false);
        Ok(())
    })
    .await
    .unwrap();
    (peak, a)
}

/// Bytes a month's answer may hold for its quarter hours, beyond the same
/// answer priced by the hour: what 30 meters' 240 kept hours fold into, with
/// room, and far below their 86,400 5-minute rows (1.4 MB as bare pairs).
const QUARTERS_BOUND: isize = 512 * 1024;

/// A month of 30 meters, each with its hourly rows and its 5-minute rows of
/// the last 10 days, under a device tariff whose price now moves at every
/// quarter hour: every kept hour of every meter is priced by its quarter
/// hours, and the answer holds at most [`QUARTERS_BOUND`] more than the same
/// month under a fixed price, which reads no 5-minute row. The figures are
/// printed (`--nocapture`).
// The guard keeps the allocation counter to this test alone, the whole test long.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn a_month_of_thirty_meters_by_quarter_hours_holds_a_bounded_memory() {
    let _one = counting::one();
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    let mut list: Vec<proto::Device> = (0..30).map(|i| meter(&format!("m{i:02}"))).collect();
    list.push(price_device("prices"));
    c.module_devices(MODULE, list, true);
    let prices = id_of(c, "prices");
    let meters: Vec<i64> = (0..30)
        .map(|i| {
            value_of(
                c,
                &id_of(c, &format!("m{i:02}")),
                "main",
                "energy_meter",
                "imported",
            )
        })
        .collect();
    let price_now = value_of(c, &prices, "now", "electricity_price", "price");
    let to = hours_ago(0);
    let from = to - 30 * DAY;
    let kept = crate::history::five_min_kept_from(now_ms());
    c.db
        .call(move |dbs| {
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
    let q = period(from, to);
    crate::core::lock(&c.model)
        .tariffs
        .set(FIRST_HOME, Some(tariffs::fixed(0.2, "EUR", None)));
    let (by_hour, a) = peak_of(c, &sa, &q).await;
    assert!(
        close(n(&a, "measured_wh"), 30.0 * 720.0 * 120.0),
        "{}",
        a["measured_wh"]
    );
    by_device(c, &prices);
    let (by_quarter, a) = peak_of(c, &sa, &q).await;
    let quarters = a["quarter_priced_hours"].as_i64().unwrap_or_default();
    assert!((239..=241).contains(&quarters), "{quarters}");
    println!(
        "a month of 30 meters: {by_hour} B at its peak priced by the hour, {by_quarter} B by quarter hours \
         ({quarters} hours of 30 meters), {} B more",
        by_quarter - by_hour
    );
    assert!(
        by_quarter - by_hour <= QUARTERS_BOUND,
        "{by_quarter} B by quarter hours against {by_hour} B by the hour"
    );
}

/// (Review A.5) One price for an hour: the balance prices the grid's energy
/// in an hour by the same quarter-hour prices as `energy_cost`, so the
/// home's rest costs what was drawn: 1 kWh at a band from half past, 0.18.
#[tokio::test]
async fn the_balance_prices_an_hour_by_its_quarter_hours() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    crate::core::lock(&c.model).meta.tz = TimeZone::utc();
    let band = |from, to, per_unit| Band {
        days: Days::EveryDay,
        from,
        to,
        per_unit,
    };
    crate::core::lock(&c.model).tariffs.set(
        FIRST_HOME,
        Some(tariffs::one(
            Price::TimeOfUse {
                bands: vec![band(0, 26, 0.1), band(26, 96, 0.3)],
                holidays_as_weekend: false,
            },
            "EUR",
            None,
        )),
    );
    c.module_devices(MODULE, vec![meter("plug"), meter("sun")], true);
    for (d, role) in [
        ("plug", crate::energy::roles::Role::Grid),
        ("sun", crate::energy::roles::Role::Solar),
    ] {
        let id = id_of(c, d);
        if let Some(x) = crate::core::lock(&c.model).devices.get_mut(&id) {
            x.parts.entry("main".into()).or_default().energy = Some(crate::energy::roles::PartEnergy {
                role: Some(role),
                ..Default::default()
            });
        }
    }
    let n0 = now_ms();
    let h0 = n0 - n0.rem_euclid(DAY) - 2 * DAY + 6 * HOUR;
    c.module_readings(
        MODULE,
        [
            (1000.0, -MINUTE),
            (1300.0, 14 * MINUTE),
            (1600.0, 29 * MINUTE),
            (1800.0, 44 * MINUTE),
            (2000.0, 59 * MINUTE),
            (2000.0, 75 * MINUTE),
        ]
        .into_iter()
        .map(|(wh, t)| counter("plug", wh, h0 + t))
        .collect(),
    );
    c.flush(true).await;
    let a = energy_of(c, &sa, &period(h0, h0 + HOUR)).await;
    assert!(close(n(&a, "energy_cost"), 0.18), "{a}");
    assert!(close(a["rest"]["cost"].as_f64().unwrap_or(f64::NAN), 0.18), "{a}");
}
