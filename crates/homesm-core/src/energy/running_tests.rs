//! Water running (energy/running.rs, docs/contracts/api.md, "Gas and
//! water", Water running): from a flow, from volume rises a minute apart
//! (and never from a meter that reports less often than every 2 minutes), a
//! pause of 2 minutes going on and one of 3 minutes ending the run; and
//! `GET /energy`'s `media.water.running` while the period runs.

use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::time::{MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol::{self as proto, Availability, Identifier, PartCapability, Reading};
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::core::{Core, lock};
use crate::model::{FIRST_HOME, Rights};

const MODULE: &str = "zigbee";

fn at(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

fn iso(s: &str) -> String {
    format_rfc3339(at(s))
}

fn water_meter(id: &str, values: &[&str]) -> proto::Device {
    proto::Device::new(
        id,
        vec![Identifier::new("zigbee_ieee", id)],
        Availability::Online,
        vec![proto::Part::new(
            "main",
            vec![PartCapability::new("water_meter").with_values(values)],
        )],
    )
    .kind("water_meter")
    .model("Test")
}

fn reading(id: &str, value: &str, x: f64, t: i64) -> Reading {
    Reading::new(id, "main", "water_meter", value, Data::Number(x))
        .at(t)
        .quality(Quality::Fresh)
}

/// The home's water at `now`, as the home's own Energy device asks.
fn water_at(c: &Arc<Core>, now: &str) -> Option<Water> {
    water(&lock(&c.model), FIRST_HOME, &|_| true, at(now))
}

fn run_of(c: &Arc<Core>, now: &str) -> Option<(String, i64)> {
    water_at(c, now)
        .and_then(|w| w.run)
        .map(|r| (format_rfc3339(r.since), r.minutes))
}

/// A shower from 14:01, its flow read each minute: at 14:05 water has run
/// for 4 minutes at 6.5 L/min, and goes on through 14:06:30 (its last flow
/// read 1.5 minutes before); by 14:07:01 it has ended, the flow then 0.
#[tokio::test]
async fn water_runs_from_its_flow() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("shower", &["flow"])], true);
    for m in 1..=5 {
        c.module_readings(
            MODULE,
            vec![reading(
                "shower",
                "flow",
                6.5,
                at("2026-06-15T14:00:00Z") + m * MINUTE,
            )],
        );
    }
    assert_eq!(
        run_of(c, "2026-06-15T14:05:00Z"),
        Some((iso("2026-06-15T14:01:00Z"), 4))
    );
    let w = water_at(c, "2026-06-15T14:05:00Z");
    assert_eq!(w.map(|w| w.flow_l_min), Some(6.5));
    assert_eq!(
        w.map(|w| w.live()),
        Some(json!({ "flow_l_min": 6.5, "minutes": 4, "since": iso("2026-06-15T14:01:00Z") }))
    );
    assert_eq!(
        run_of(c, "2026-06-15T14:06:30Z"),
        Some((iso("2026-06-15T14:01:00Z"), 5))
    );
    let w = water_at(c, "2026-06-15T14:07:01Z");
    assert_eq!(w.and_then(|w| w.run), None);
    assert_eq!(
        w.map(|w| w.live()),
        Some(json!({ "flow_l_min": 0.0, "minutes": 0 }))
    );
}

/// A meter that counts only volume, read each minute: each rise is a
/// moment, and its flow now is its last rise over the minute between; a
/// meter read every 5 minutes never runs, however much it rose.
#[tokio::test]
async fn water_runs_from_volume_rises_read_within_two_minutes() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(
        MODULE,
        vec![water_meter("slow", &[]), water_meter("main", &[])],
        true,
    );
    c.module_readings(
        MODULE,
        vec![reading("slow", "volume", 100.0, at("2026-06-15T13:00:00Z"))],
    );
    c.module_readings(
        MODULE,
        vec![reading("slow", "volume", 130.0, at("2026-06-15T13:05:00Z"))],
    );
    assert_eq!(run_of(c, "2026-06-15T13:05:00Z"), None, "read 5 minutes apart");
    for (m, v) in [(0, 100.0), (1, 106.0), (2, 112.0), (3, 118.0)] {
        c.module_readings(
            MODULE,
            vec![reading(
                "main",
                "volume",
                v,
                at("2026-06-15T14:00:00Z") + m * MINUTE,
            )],
        );
    }
    assert_eq!(
        run_of(c, "2026-06-15T14:03:00Z"),
        Some((iso("2026-06-15T14:01:00Z"), 2)),
        "from the first rise"
    );
    let w = water_at(c, "2026-06-15T14:03:00Z");
    assert!(w.is_some_and(|w| (w.flow_l_min - 6.0).abs() < 1e-9), "{w:?}");
}

/// A pause of 2 minutes, with flow readings of 0, does not end the run:
/// water still runs, its flow now 0; one of 3 minutes ends it, and a tap
/// opened after starts a new run.
#[tokio::test]
async fn a_pause_of_three_minutes_ends_the_run() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("tap", &["flow"])], true);
    let t = |m: i64| at("2026-06-15T14:00:00Z") + m * MINUTE;
    for (m, f) in [(1, 6.5), (2, 6.5), (3, 0.0), (4, 0.0), (5, 0.0)] {
        c.module_readings(MODULE, vec![reading("tap", "flow", f, t(m))]);
    }
    assert_eq!(
        run_of(c, "2026-06-15T14:04:00Z"),
        Some((iso("2026-06-15T14:01:00Z"), 3))
    );
    assert_eq!(
        water_at(c, "2026-06-15T14:04:00Z").map(|w| w.flow_l_min),
        Some(0.0)
    );
    assert_eq!(run_of(c, "2026-06-15T14:05:00Z"), None, "3 minutes without flow");
    c.module_readings(MODULE, vec![reading("tap", "flow", 4.0, t(6))]);
    assert_eq!(
        run_of(c, "2026-06-15T14:06:00Z"),
        Some((iso("2026-06-15T14:06:00Z"), 0))
    );
}

async fn energy_of(c: &Arc<Core>, sa: &str, q: &str) -> Json {
    let r = call(c, As::Cookie(sa), None, "GET", &format!("/energy?{q}"), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
}

/// `GET /energy` gives water running in an answer whose period runs, the
/// same as the Energy device reads; a period before has none.
#[tokio::test]
async fn get_energy_gives_water_running_while_the_period_runs() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let sa = session(c, &amy);
    c.module_devices(MODULE, vec![water_meter("shower", &["flow"])], true);
    let now = now_ms();
    for m in (0..=4).rev() {
        c.module_readings(
            MODULE,
            vec![reading("shower", "flow", 6.5, now - m * MINUTE - 5_000)],
        );
    }
    let since = now - 4 * MINUTE - 5_000;
    let a = energy_of(c, &sa, "period=day").await;
    let r = &a["media"]["water"]["running"];
    assert_eq!(r["since"], format_rfc3339(since), "{a}");
    assert_eq!(r["minutes"], 4, "{a}");
    assert_eq!(r["flow_l_min"], 6.5, "{a}");
    let before = format!(
        "from={}&to={}",
        format_rfc3339(now - 3 * 24 * 60 * MINUTE),
        format_rfc3339(now - 2 * 24 * 60 * MINUTE)
    );
    let a = energy_of(c, &sa, &before).await;
    assert!(a["media"]["water"].get("running").is_none(), "{a}");
}

/// (Review A.15) A device gone takes its parts' moments with it.
#[tokio::test]
async fn a_device_gone_takes_its_moments() {
    let h = home().await;
    let c = &h.core;
    c.module_devices(MODULE, vec![water_meter("tap", &["flow"])], true);
    c.module_readings(MODULE, vec![reading("tap", "flow", 6.5, now_ms())]);
    assert_eq!(lock(&c.model).runs.len(), 1);
    let id = lock(&c.model)
        .device_id_for(MODULE, "tap")
        .cloned()
        .unwrap_or_default();
    c.forget_device(&id);
    assert!(lock(&c.model).runs.is_empty());
}
