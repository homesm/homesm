//! Charging sessions (docs/contracts/api.md, "Energy", Charging sessions;
//! `GET /energy/sessions`): each charging of a car at a charger part, from
//! its `state` `charging` with a car plugged in to the car unplugged (or,
//! without `plugged`, to its `state` back to `available`), or for a charger
//! part known by its power alone from above [`SESSION_W`] to its last moment
//! above it before [`IDLE_MS`] below it. Its energy is the part's own total's
//! rise, else its `session_energy` across resets; its solar share, what the
//! home paid per kWh and its CO₂ come from the home's balance in each step
//! it charged (energy/balance.rs, [`balance::session_steps`]), weighted by
//! what it charged in the step.
//!
//! After each periodic write the sessions are followed ([`roll`]): a
//! session's row is written in `stats.db` when it starts (`energy_session`,
//! no end), and its figures when it ends, so they outlive the 5-minute rows;
//! the running one's figures are worked out when asked. A session is worked
//! out again with the days it falls in ([`redo`]), deleted with a flat's
//! statistics ([`delete_home`]) and carried in a home's package.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::roles::{self, Role};
use super::{Counted, MAX_DAYS, Setup, balance, ins_outs, instant, periods, round, work_of};
use crate::api::{ApiError, Auth, Principal, R, ok, visible_device};
use crate::core::{Core, lock};
use crate::history;
use crate::model::{Model, Right};

/// A charger part known by its power alone charges above this, in W.
pub const SESSION_W: f64 = 100.0;
/// ... and its session ends this long below it.
pub const IDLE_MS: i64 = 30 * MINUTE;
/// The sessions of a page at most.
pub const MAX_PAGE: usize = 200;
/// The rows of a home's sessions a page reads at most.
pub const MAX_READ: usize = 10_000;
/// The sessions one pass writes per charger at most.
pub const MAX_PASS: usize = 200;
/// A 5-minute step.
const FIVE: i64 = 5 * MINUTE;

/// The table, as `stats.db` holds it (db.rs).
pub const TABLE: &str = "
    CREATE TABLE IF NOT EXISTS energy_session (
        home TEXT NOT NULL, device TEXT NOT NULL, part TEXT NOT NULL, start INTEGER NOT NULL,
        end_at INTEGER, doc TEXT,
        PRIMARY KEY (home, device, part, start)) WITHOUT ROWID;";

const NEWEST_SQL: &str = "SELECT start, end_at FROM energy_session
     WHERE home = ?1 AND device = ?2 AND part = ?3 ORDER BY start DESC LIMIT 1";
const START_SQL: &str = "INSERT OR IGNORE INTO energy_session (home, device, part, start, end_at, doc)
     VALUES (?1, ?2, ?3, ?4, NULL, NULL)";
const END_SQL: &str = "INSERT OR REPLACE INTO energy_session (home, device, part, start, end_at, doc)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const LIST_SQL: &str = "SELECT device, part, start, end_at, doc FROM energy_session
     WHERE home = ?1 AND start >= ?2 AND start < ?3
       AND device || '/' || part IN (SELECT value FROM json_each(?5))
     ORDER BY start DESC LIMIT ?4";
const ENDED_SQL: &str = "SELECT device, part, start, end_at, doc FROM energy_session
     WHERE home = ?1 AND start < ?3 AND end_at > ?2 ORDER BY start LIMIT ?4";
const DELETE_SQL: &str = "DELETE FROM energy_session WHERE home = ?1";
/// A home's sessions that ended, oldest first: what its package carries.
pub(crate) const PACKAGE_SQL: &str = "SELECT device, part, start, end_at, doc FROM energy_session
     WHERE home = ?1 AND end_at IS NOT NULL ORDER BY start";

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

// ------------------------------------------------------------------ a session's figures

/// A session's figures, as its row keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Figures {
    pub wh: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solar_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub co2_g: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours_missing: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle: Option<String>,
    /// What it charged in each slot (`(start, length, Wh)`, at most
    /// [`MAX_SLOTS`]), kept so that a redo after its 5-minute rows are gone
    /// keeps its energy and its steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<(i64, i64, f64)>,
}

/// The slots a session keeps at most: a week of 5-minute steps.
pub const MAX_SLOTS: usize = 7 * 24 * 12;

/// What a session charged in each slot of its time (`(start, length,
/// Wh)`), weighted by the balance's steps ([`balance::StepPaid`], oldest
/// first): its energy from the sun, its cost at what the home paid, its CO₂
/// over the hours with an intensity, and the hours with energy drawn and
/// none, each hour once.
pub fn weigh(slots: &[(i64, i64, f64)], steps: &[balance::StepPaid]) -> (f64, f64, f64, f64, u32) {
    let (mut wh, mut sun, mut cost, mut co2) = (0.0, 0.0, 0.0, 0.0);
    let mut missing: Vec<i64> = Vec::new();
    for &(t, len, x) in slots {
        if x <= 0.0 || len <= 0 {
            continue;
        }
        let first = steps.partition_point(|s| s.start + s.len <= t);
        let mut placed = 0.0;
        for s in steps.iter().skip(first).take_while(|s| s.start < t + len) {
            let overlap = (s.start + s.len).min(t + len) - s.start.max(t);
            if overlap <= 0 {
                continue;
            }
            let part = x * overlap as f64 / len as f64;
            placed += part;
            sun += part * s.per_wh[0];
            cost += part * s.per_wh[1];
            if s.missing {
                let h = roles::hour_of(s.start);
                if !missing.contains(&h) && missing.len() < 10_000 {
                    missing.push(h);
                }
            } else {
                co2 += part * s.per_wh[3];
            }
        }
        wh += placed;
    }
    (
        wh,
        sun,
        cost,
        co2,
        u32::try_from(missing.len()).unwrap_or(u32::MAX),
    )
}

/// A charger's `session_energy` over a session: each run's last reading
/// before a drop (a reset) added to the last run's.
pub fn session_energy(readings: &[(i64, Option<f64>)]) -> Option<f64> {
    let mut total = 0.0;
    let mut last: Option<f64> = None;
    for x in readings.iter().filter_map(|(_, x)| *x) {
        if let Some(l) = last
            && x < l
        {
            total += l;
        }
        last = Some(x);
    }
    last.map(|l| total + l)
}

// ------------------------------------------------------------------ finding sessions

/// The sessions of a charger with `ev_charger` from its state changes
/// (`charging`: whether it charges then; `available`: whether it has no car)
/// and its `plugged` changes, oldest first, up to `until`: from `charging`
/// with a car plugged in to `plugged` false, or with no `plugged` to the
/// state `available`. `(start, end)`, no end for one that runs.
pub fn by_state(
    states: &[(i64, bool, bool)],
    plugged: &[(i64, bool)],
    until: i64,
) -> Vec<(i64, Option<i64>)> {
    let mut events: Vec<(i64, u8, bool, bool)> = states
        .iter()
        .map(|&(t, charging, available)| (t, 1, charging, available))
        .chain(plugged.iter().map(|&(t, p)| (t, 0, p, false)))
        .filter(|x| x.0 <= until)
        .collect();
    events.sort_by_key(|x| (x.0, x.1));
    let with_plugged = !plugged.is_empty();
    let mut is_plugged: Option<bool> = None;
    let mut start: Option<i64> = None;
    let mut out = Vec::new();
    // At one instant the plug first, then the state.
    for (t, kind, a, b) in events {
        if kind == 0 {
            is_plugged = Some(a);
            if !a && let Some(s) = start.take() {
                out.push((s, Some(t)));
            }
            continue;
        }
        let (charging, available) = (a, b);
        if charging && start.is_none() && is_plugged != Some(false) {
            start = Some(t);
        } else if available
            && !with_plugged
            && let Some(s) = start.take()
        {
            out.push((s, Some(t)));
        }
    }
    if let Some(s) = start {
        out.push((s, None));
    }
    out
}

/// The sessions of a charger part known by its power alone from its power
/// readings (W, oldest first) up to `until`: from a reading above
/// [`SESSION_W`] to its last moment above it (the reading that took it
/// below), once [`IDLE_MS`] passed below. `(start, end)`, no end for one
/// that runs.
pub fn by_power(readings: &[(i64, Option<f64>)], until: i64) -> Vec<(i64, Option<i64>)> {
    let mut out = Vec::new();
    let mut start: Option<i64> = None;
    // When it went below, while a session runs.
    let mut fell: Option<i64> = None;
    for &(t, x) in readings.iter().filter(|r| r.0 <= until) {
        let above = x.is_some_and(|w| w > SESSION_W);
        if let (Some(s), Some(f)) = (start, fell)
            && t - f >= IDLE_MS
        {
            out.push((s, Some(f)));
            start = None;
            fell = None;
        }
        match (above, start) {
            (true, None) => start = Some(t),
            (true, Some(_)) => fell = None,
            (false, Some(_)) if fell.is_none() => fell = Some(t),
            _ => {}
        }
    }
    match (start, fell) {
        (Some(s), Some(f)) if until - f >= IDLE_MS => out.push((s, Some(f))),
        (Some(s), _) => out.push((s, None)),
        _ => {}
    }
    out
}

/// A charger part followed for its sessions: its place among the parts
/// counted, its counted value (its own total, or a helper's), and its
/// `ev_charger` state (with the positions of `charging` and `available`),
/// `plugged` and `session_energy`, else its power.
#[derive(Debug, Clone)]
pub(super) struct Charger {
    pub device: String,
    pub part: String,
    k: usize,
    value: Option<i64>,
    /// Its counted value is a helper's (energy from power), not its own.
    helper: bool,
    state: Option<(i64, i64, i64)>,
    plugged: Option<i64>,
    session_energy: Option<i64>,
    power: Option<i64>,
}

/// The position of `option` among a value's options, as history keeps it.
fn option_of(m: &Model, (device, part, cap, value): (&str, &str, &str, &str), option: &str) -> i64 {
    let options = m
        .devices
        .get(device)
        .and_then(|d| d.part_capability(part, cap))
        .and_then(|pc| pc.limits.get(value))
        .and_then(|l| l.options.clone())
        .or_else(|| {
            Catalogue::get()
                .capability(cap)
                .and_then(|c| c.value(value))
                .map(|v| v.options.clone())
        })
        .unwrap_or_default();
    options
        .iter()
        .position(|o| o == option)
        .and_then(|i| i64::try_from(i).ok())
        .unwrap_or(-1)
}

/// The charger parts of `s` (role `charger`), at most [`balance::MAX_CHARGERS`].
pub(super) fn chargers(m: &Model, counted: &[Counted]) -> Vec<Charger> {
    counted
        .iter()
        .enumerate()
        .filter(|(_, c)| c.role == Role::Charger)
        .take(balance::MAX_CHARGERS)
        .map(|(k, c)| {
            let (dev, part) = c
                .counts
                .clone()
                .unwrap_or_else(|| (c.device.clone(), c.part.clone()));
            let id = |cap: &str, value: &str| {
                m.value_ids
                    .get(&(dev.clone(), part.clone(), cap.to_owned(), value.to_owned()))
                    .copied()
            };
            let state = id("ev_charger", "state").map(|v| {
                let at = |o: &str| option_of(m, (&dev, &part, "ev_charger", "state"), o);
                (v, at("charging"), at("available"))
            });
            Charger {
                device: c.device.clone(),
                part: c.part.clone(),
                k,
                value: c.value,
                helper: c.counts.is_some(),
                state,
                plugged: id("ev_charger", "plugged"),
                session_energy: id("ev_charger", "session_energy"),
                power: id("power_measurement", "power")
                    .or_else(|| id("ev_charger", "power"))
                    .or_else(|| id("energy_meter", "power")),
            }
        })
        .collect()
}

/// Reads a value's points from `from` to `until` a chunk of
/// `limit` at a time, newest last, each to `put`: never more than the
/// history keeps, however dense.
fn read_chunked<T>(
    mut read: impl FnMut(i64) -> Result<Vec<(i64, T)>, String>,
    from: i64,
    limit: usize,
    mut put: impl FnMut(i64, T),
) -> Result<(), String> {
    let mut c = from;
    for _ in 0..100_000 {
        let rows = read(c)?;
        let n = rows.len();
        let mut last = None;
        for (t, x) in rows {
            put(t, x);
            last = Some(t);
        }
        match last {
            Some(t) if n >= limit && t >= c => c = t + 1,
            _ => break,
        }
    }
    Ok(())
}

/// The sessions of `ch` from `from` to `until`, from its readings; with
/// the start of its session that runs (`running`), from it, whatever its
/// age.
fn find(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<history::History>,
    ch: &Charger,
    (from, until): (i64, i64),
    running: Option<i64>,
) -> Result<Vec<(i64, Option<i64>)>, String> {
    let limit = history::MAX_POINTS;
    if let Some((v, charging, available)) = ch.state {
        let mut states: Vec<(i64, bool, bool)> = running.map(|s| (s, true, false)).into_iter().collect();
        read_chunked(
            |c| history::read_raw_states(dbs, shared, v, (c, until), limit, None),
            from,
            limit,
            |t, s| {
                let x = (t, s == charging, s == available);
                if states.last().is_none_or(|l| (l.1, l.2) != (x.1, x.2)) && states.len() < limit * 10 {
                    states.push(x);
                }
            },
        )?;
        let mut plugged: Vec<(i64, bool)> = Vec::new();
        if let Some(p) = ch.plugged {
            plugged.extend(running.map(|s| (s, true)));
            read_chunked(
                |c| history::read_raw_states(dbs, shared, p, (c, until), limit, None),
                from,
                limit,
                |t, s| {
                    if plugged.last().is_none_or(|l| l.1 != (s != 0)) && plugged.len() < limit * 10 {
                        plugged.push((t, s != 0));
                    }
                },
            )?;
        }
        return Ok(by_state(&states, &plugged, until));
    }
    let Some(v) = ch.power else {
        return Ok(Vec::new());
    };
    // Only where it crosses the threshold, and the newest: a dense standby
    // series never hides a session.
    let mut points: Vec<(i64, Option<f64>)> =
        running.map(|s| (s, Some(SESSION_W + 1.0))).into_iter().collect();
    read_chunked(
        |c| history::read_raw_numbers(dbs, shared, v, (c, until), limit, None),
        from,
        limit,
        |t, x| crossing(&mut points, (t, x), limit * 10),
    )?;
    Ok(by_power(&points, until))
}

/// Keeps a power reading where it crosses [`SESSION_W`] (the first of each
/// run above or below it), at most `most`: what [`by_power`] needs of a
/// series however dense.
pub fn crossing(points: &mut Vec<(i64, Option<f64>)>, p: (i64, Option<f64>), most: usize) {
    let above = |x: &Option<f64>| x.is_some_and(|w| w > SESSION_W);
    if points.last().is_none_or(|l| above(&l.1) != above(&p.1)) && points.len() < most {
        points.push(p);
    }
}

/// A session that ran when the core started again and that the readings
/// after it show ended: it ended at the charger's last reading before the
/// core stopped (`last_before`).
pub fn restart_end(start: i64, end: i64, started: i64, last_before: Option<i64>) -> i64 {
    match last_before {
        Some(l) if start < started && end >= started && l >= start => l,
        _ => end,
    }
}

/// The charger's last reading before `t`, of its state, plug or power.
fn last_reading(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<history::History>,
    ch: &Charger,
    (from, t): (i64, i64),
) -> Result<Option<i64>, String> {
    let mut last = None;
    for v in [ch.state.map(|x| x.0), ch.plugged].into_iter().flatten() {
        read_chunked(
            |c| history::read_raw_states(dbs, shared, v, (c, t - 1), history::MAX_POINTS, None),
            from,
            history::MAX_POINTS,
            |x, _| last = last.max(Some(x)),
        )?;
    }
    if let Some(v) = ch.power {
        read_chunked(
            |c| history::read_raw_numbers(dbs, shared, v, (c, t - 1), history::MAX_POINTS, None),
            from,
            history::MAX_POINTS,
            |x, _| last = last.max(Some(x)),
        )?;
    }
    Ok(last)
}

// ------------------------------------------------------------------ working a session out

/// What `ch` charged over `(a, b)`, in slots `(start, length, Wh)`: its
/// counted value's 5-minute rows where they exist, each cut to the session,
/// else the hour's energy in proportion to the part of it the session
/// holds.
fn slots_of(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<history::History>,
    w: &super::Work,
    ch: &Charger,
    (a, b): (i64, i64),
) -> Result<Vec<(i64, i64, f64)>, String> {
    let Some(v) = ch.value else {
        return Ok(Vec::new());
    };
    let first = roles::hour_of(a.max(b - MAX_DAYS as i64 * DAY));
    let mut five: BTreeMap<i64, f64> = BTreeMap::new();
    for r in history::read_stats(dbs, v, first, b, false, history::MAX_POINTS)?.rows {
        five.insert(r.start, r.sum.unwrap_or(0.0));
    }
    let u = lock(shared).unwritten(v, false);
    for r in u.ended.iter().chain(u.running.as_ref()) {
        if r.start >= first && r.start < b {
            five.insert(r.start, r.sum.unwrap_or(0.0));
        }
    }
    let (ins, _) = ins_outs(w, first, b, |_| false);
    let hourly = ins.get(ch.k);
    let cut = |t: i64, len: i64, x: f64| -> f64 {
        let overlap = (t + len).min(b) - t.max(a);
        if overlap <= 0 {
            0.0
        } else {
            x * overlap as f64 / len as f64
        }
    };
    let mut out = Vec::new();
    let mut hour = first;
    while hour < b && out.len() < balance::MAX_STEP_PAID * MAX_DAYS {
        let rows: Vec<(i64, f64)> = five.range(hour..hour + HOUR).map(|(t, x)| (*t, *x)).collect();
        if rows.is_empty() {
            let x = hourly.and_then(|m| m.get(&hour)).copied().unwrap_or(0.0);
            out.push((hour, HOUR, cut(hour, HOUR, x)));
        } else {
            for (t, x) in rows {
                out.push((t, FIVE, cut(t, FIVE, x)));
            }
        }
        hour += HOUR;
    }
    Ok(out)
}

/// The one car of the home that charged while the session did (its
/// `vehicle.charging` at `charging` in `(a, b)`); none when none or more
/// than one did.
fn vehicle_of(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<history::History>,
    cars: &[Car],
    (a, b): (i64, i64),
    circle: Option<((f64, f64), f64)>,
) -> Result<Option<String>, String> {
    let mut found = None;
    for car in cars {
        let states = history::read_raw_states(dbs, shared, car.charging, (a, b), history::MAX_POINTS, None)?;
        let Some(&(t, _)) = states.iter().find(|(_, s)| *s == car.option) else {
            continue;
        };
        // A car that gives its position counts only in the home's circle.
        if let (Some(lat), Some(lon)) = car.position {
            let at = |v: i64| -> Result<Option<f64>, String> {
                let r = history::read_raw_numbers(dbs, shared, v, (t, t), 4, None)?;
                Ok(r.last().and_then(|x| x.1))
            };
            let here = match (at(lat)?, at(lon)?) {
                (Some(y), Some(x)) => Some((y, x)),
                _ => None,
            };
            if !in_circle(here, circle) {
                continue;
            }
        }
        {
            let device = &car.device;
            if found.is_some() {
                return Ok(None);
            }
            found = Some(device.clone());
        }
    }
    Ok(found)
}

/// Whether a place is in the home's own circle (its centre and radius);
/// not without either.
pub fn in_circle(here: Option<(f64, f64)>, circle: Option<((f64, f64), f64)>) -> bool {
    match (here, circle) {
        (Some(p), Some((c, r))) => crate::zones::distance(p, c) <= r,
        _ => false,
    }
}

/// A car of the home: its `vehicle.charging` value and the position of
/// `charging` among its options, and its latitude and longitude values.
#[derive(Debug, Clone)]
struct Car {
    device: String,
    charging: i64,
    option: i64,
    position: (Option<i64>, Option<i64>),
}

/// The cars of a home: each device with `vehicle.charging`, with that
/// value and the position of `charging`.
fn cars_of(m: &Model, home: &str) -> Vec<Car> {
    m.devices
        .values()
        .filter(|d| d.home == home)
        .flat_map(|d| {
            d.info.parts.iter().filter_map(move |p| {
                let v = m.value_ids.get(&(
                    d.id.clone(),
                    p.part.clone(),
                    "vehicle".to_owned(),
                    "charging".to_owned(),
                ))?;
                Some((d.id.clone(), p.part.clone(), *v))
            })
        })
        .take(balance::MAX_CHARGERS)
        .map(|(d, part, v)| {
            let option = option_of(m, (&d, &part, "vehicle", "charging"), "charging");
            let id = |x: &str| {
                m.value_ids
                    .get(&(d.clone(), part.clone(), "vehicle".to_owned(), x.to_owned()))
                    .copied()
            };
            let position = (id("latitude"), id("longitude"));
            Car {
                device: d,
                charging: v,
                option,
                position,
            }
        })
        .collect()
}

/// `wh` spread over the hours of `(a, b)` in proportion to their time: a
/// session known by its `session_energy` alone.
pub fn spread(wh: f64, (a, b): (i64, i64)) -> Vec<(i64, i64, f64)> {
    let mut out = Vec::new();
    let mut hour = roles::hour_of(a);
    while hour < b && b > a && out.len() < MAX_SLOTS {
        let overlap = (hour + HOUR).min(b) - hour.max(a);
        out.push((hour, HOUR, wh * overlap as f64 / (b - a) as f64));
        hour += HOUR;
    }
    out
}

/// The figures of `ch`'s session from `a` to `b` (now for one that runs;
/// at most 400 days), on the database thread: its energy (its part's own
/// total, else its `session_energy` across resets, else what its helper
/// counted; `kept`'s, a redo's, where its row has its slots), and from the
/// home's balance of the days that hold it, each step it charged weighted
/// by what it charged.
pub(super) fn figures_on(
    core: &Core,
    dbs: &crate::db::Dbs,
    s: &Setup,
    ch: &Charger,
    (a, b): (i64, i64),
    now: i64,
    kept: Option<&Figures>,
) -> Result<Figures, String> {
    let a = a.max(b - MAX_DAYS as i64 * DAY);
    let tz = s.tz.clone();
    let (first, last) = (tz.local_day(a), tz.local_day((b - 1).max(a)));
    let midnights: Vec<i64> = (first..=last).map(|d| periods::midnight(&tz, d)).collect();
    let span = (
        midnights.first().copied().unwrap_or(a),
        periods::midnight(&tz, last + 1),
    );
    let apart = super::roles_api::phases_apart(&dbs.home, &s.home)?;
    let mut w = work_of(core, &dbs.stats, s, midnights, span, (now, apart))?;
    balance::rollup(core, dbs, s, &mut w, span, now)?;
    let (steps, with_grid) = balance::session_steps(&w, (a, b));
    // Its energy and its slots: kept from its row, else its own total,
    // else its `session_energy` spread over its time, else its helper's.
    let session = |dbs: &crate::db::Dbs| -> Result<Option<f64>, String> {
        let Some(v) = ch.session_energy else {
            return Ok(None);
        };
        let r = history::read_raw_numbers(dbs, &core.history, v, (a, b), history::MAX_POINTS, None)?;
        Ok(session_energy(&r))
    };
    let (wh, slots) = match kept.filter(|k| !k.slots.is_empty()) {
        Some(k) => (k.wh, k.slots.clone()),
        None if ch.value.is_some() && !ch.helper => {
            let slots = slots_of(dbs, &core.history, &w, ch, (a, b))?;
            (slots.iter().map(|x| x.2).sum(), slots)
        }
        None => match session(dbs)? {
            Some(wh) => (wh, spread(wh, (a, b))),
            None => {
                let slots = slots_of(dbs, &core.history, &w, ch, (a, b))?;
                (slots.iter().map(|x| x.2).sum(), slots)
            }
        },
    };
    let (placed, sun, cost, co2, missing) = weigh(&slots, &steps);
    let rp = super::RoleParts::of(&w.parts);
    let mut f = Figures {
        wh,
        ..Figures::default()
    };
    if placed > 0.0 {
        if with_grid && !rp.solar.is_empty() {
            f.solar_share = Some((sun / placed).clamp(0.0, 1.0));
        }
        if let Some(p) = &w.pricing {
            let avg = cost / placed * 1000.0;
            f.avg_price = Some(avg);
            f.cost = Some(wh / 1000.0 * avg);
            f.currency = Some(p.currency.clone());
        }
        if with_grid && w.balance.carbon.is_some() {
            f.co2_g = Some(co2.max(0.0));
            f.hours_missing = Some(missing);
        }
    }
    let (cars, circle) = {
        let m = lock(&core.model);
        let radius = m.whereabouts.of(&s.home).home_radius as f64 + crate::zones::EDGE_M;
        (cars_of(&m, &s.home), m.location_of(&s.home).map(|c| (c, radius)))
    };
    f.vehicle = vehicle_of(dbs, &core.history, &cars, (a, b), circle)?;
    if slots.len() <= MAX_SLOTS {
        f.slots = slots;
    }
    Ok(f)
}

// ------------------------------------------------------------------ following them

/// Follows the sessions of each home's chargers at `now`, a home per
/// database call ([`step`]).
pub(super) async fn roll(core: &Arc<Core>, now: i64) {
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.homes()
            .iter()
            .filter(|h| m.energy.on(&h.id))
            .map(|h| h.id.clone())
            .collect()
    };
    for home in homes {
        let (c, h) = (core.clone(), home.clone());
        if let Err(x) = core.db.call(move |dbs| step(&c, dbs, &h, now)).await {
            tracing::warn!("energy: the charging sessions of {home} were not followed: {x}");
        }
    }
}

/// A home's chargers' sessions since each one's newest row (the start of
/// one that runs, the end of one that ended, else the history kept): a
/// session that starts gets its row, with no end; one that ended its end
/// and figures.
pub(super) fn step(core: &Core, dbs: &crate::db::Dbs, home: &str, now: i64) -> Result<(), String> {
    let (s, list) = {
        let m = lock(&core.model);
        if !m.is_home(home) {
            return Ok(());
        }
        let s = Setup::home(&m, home);
        let list = chargers(&m, s.counted());
        (s, list)
    };
    for ch in &list {
        let newest: Option<(i64, Option<i64>)> = dbs
            .stats
            .prepare_cached(NEWEST_SQL)
            .and_then(|mut st| {
                st.query_row(params![home, ch.device, ch.part], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
            })
            .map_err(e)?;
        // From the start of the one that runs, whatever its age; else from
        // the end of the newest, else the history kept.
        let kept = now - crate::KEEP_HISTORY_MS;
        let (from, running) = match newest {
            Some((start, None)) => (start, Some(start)),
            Some((_, Some(end))) => ((end + 1).max(kept), None),
            None => (kept, None),
        };
        let found = find(dbs, &core.history, ch, (from, now), running)?;
        for (start, end) in found
            .into_iter()
            .filter(|(a, z)| z.is_none_or(|z| z > *a))
            .take(MAX_PASS)
        {
            match end {
                // Never a second running row for the charger.
                None if running.is_some_and(|r| r != start) => {}
                None => {
                    dbs.stats
                        .prepare_cached(START_SQL)
                        .and_then(|mut st| st.execute(params![home, ch.device, ch.part, start]))
                        .map_err(e)?;
                }
                Some(end) => {
                    // Ended while the core was not running: at its last
                    // reading before the core stopped.
                    let last = if start < core.started && end >= core.started {
                        last_reading(dbs, &core.history, ch, (start, core.started))?
                    } else {
                        None
                    };
                    let end = restart_end(start, end, core.started, last);
                    if running.is_some_and(|r| r != start) {
                        // The row that ran is this session's.
                        delete_row(&dbs.stats, home, ch, running)?;
                    }
                    let f = figures_on(core, dbs, &s, ch, (start, end), now, None)?;
                    write_ended(&dbs.stats, home, ch, (start, end), &f)?;
                }
            }
        }
    }
    Ok(())
}

fn delete_row(stats: &Connection, home: &str, ch: &Charger, start: Option<i64>) -> Result<(), String> {
    let Some(start) = start else { return Ok(()) };
    stats
        .execute(
            "DELETE FROM energy_session WHERE home = ?1 AND device = ?2 AND part = ?3 AND start = ?4",
            params![home, ch.device, ch.part, start],
        )
        .map_err(e)?;
    Ok(())
}

fn write_ended(
    stats: &Connection,
    home: &str,
    ch: &Charger,
    (start, end): (i64, i64),
    f: &Figures,
) -> Result<(), String> {
    let doc = serde_json::to_string(f).map_err(e)?;
    stats
        .prepare_cached(END_SQL)
        .and_then(|mut st| st.execute(params![home, ch.device, ch.part, start, end, doc]))
        .map_err(e)?;
    Ok(())
}

/// Works out again the figures of a home's sessions that ended and started
/// within `span`: its days were made again (energy/days.rs).
pub(super) fn redo(
    core: &Core,
    dbs: &crate::db::Dbs,
    s: &Setup,
    span: (i64, i64),
    now: i64,
) -> Result<(), String> {
    let rows: Vec<(String, String, i64, i64, Option<String>)> = {
        let mut st = dbs.stats.prepare_cached(ENDED_SQL).map_err(e)?;
        st.query_map(params![s.home, span.0, span.1, MAX_READ as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    if rows.is_empty() {
        return Ok(());
    }
    let list = chargers(&lock(&core.model), s.counted());
    for (device, part, start, end, doc) in rows {
        let Some(ch) = list.iter().find(|c| c.device == device && c.part == part) else {
            continue;
        };
        // Its energy and steps as its row keeps them; prices, solar share
        // and CO2 from the days as they are now.
        let kept: Option<Figures> = doc.and_then(|d| serde_json::from_str(&d).ok());
        let f = figures_on(core, dbs, s, ch, (start, end), now, kept.as_ref())?;
        write_ended(&dbs.stats, &s.home, ch, (start, end), &f)?;
    }
    Ok(())
}

/// Deletes a home's sessions: a flat's move-out.
pub(crate) fn delete_home(stats: &Connection, home: &str) -> Result<usize, String> {
    stats
        .prepare_cached(DELETE_SQL)
        .and_then(|mut st| st.execute([home]))
        .map_err(e)
}

/// Puts a session a package brought in (its charger's id here), unless
/// the home has it.
pub(crate) fn put_imported(stats: &Connection, home: &str, line: &Json) -> Result<usize, String> {
    let text = |k: &str| line[k].as_str().map(str::to_owned);
    let (Some(device), Some(part), Some(start), Some(end)) = (
        text("device"),
        text("part"),
        line["start"].as_i64(),
        line["end"].as_i64(),
    ) else {
        return Ok(0);
    };
    let f: Figures = serde_json::from_value(line.clone()).unwrap_or_default();
    let doc = serde_json::to_string(&f).map_err(e)?;
    stats
        .prepare_cached(
            "INSERT OR IGNORE INTO energy_session (home, device, part, start, end_at, doc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .and_then(|mut st| st.execute(params![home, device, part, start, end, doc]))
        .map_err(e)
}

/// A session that ended as a line of a home's package (`energy_session`).
pub(crate) fn package_line(device: &str, part: &str, start: i64, end: i64, doc: Option<&str>) -> Json {
    let f: Figures = doc.and_then(|d| serde_json::from_str(d).ok()).unwrap_or_default();
    let mut v = serde_json::to_value(&f).unwrap_or_else(|_| json!({}));
    if let Some(o) = v.as_object_mut() {
        o.remove("slots");
    }
    v["device"] = json!(device);
    v["part"] = json!(part);
    v["start"] = json!(start);
    v["end"] = json!(end);
    v
}

// ------------------------------------------------------------------ the API

#[derive(Deserialize)]
struct SessionsQuery {
    from: Option<String>,
    to: Option<String>,
    device: Option<String>,
}

async fn get_sessions(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<SessionsQuery>) -> R {
    ok(sessions_json(
        &core,
        &p,
        q.from.as_deref(),
        q.to.as_deref(),
        q.device.as_deref(),
        now_ms(),
    )
    .await?)
}

/// `EnergySessions` of `p`'s home: the sessions of the chargers they may
/// see that started from `from` to before `to`, newest first, a page.
pub(crate) async fn sessions_json(
    core: &Arc<Core>,
    p: &Principal,
    from: Option<&str>,
    to: Option<&str>,
    device: Option<&str>,
    now: i64,
) -> Result<Json, ApiError> {
    let from = instant(
        "/from",
        from.ok_or_else(|| ApiError::invalid("/from", "from is needed"))?,
    )?;
    let to = instant("/to", to.ok_or_else(|| ApiError::invalid("/to", "to is needed"))?)?;
    if from > to {
        return Err(ApiError::invalid("/to", "to before from"));
    }
    if to - from > MAX_DAYS as i64 * DAY {
        return Err(ApiError::invalid("/to", "a period of at most 400 days"));
    }
    if let Some(d) = device {
        visible_device(core, p, d, Right::See)?;
    }
    let (s, list, seen_cars) = {
        let m = lock(&core.model);
        let s = Setup::home(&m, &p.home);
        let list: Vec<Charger> = chargers(&m, s.counted())
            .into_iter()
            .filter(|c| p.device_right(&m, &c.device) >= Right::See)
            .filter(|c| device.is_none_or(|d| c.device == d))
            .collect();
        let cars: Vec<String> = cars_of(&m, &p.home)
            .into_iter()
            .map(|c| c.device)
            .filter(|d| p.device_right(&m, d) >= Right::See)
            .collect();
        (s, list, cars)
    };
    if list.is_empty() {
        return Ok(json!({ "sessions": [], "more": false }));
    }
    let c2 = core.clone();
    let home = p.home.clone();
    let (rows, more) = core
        .db
        .call(move |dbs| {
            // Only the chargers the person may see, before the limit.
            let seen = json!(
                list.iter()
                    .map(|c| format!("{}/{}", c.device, c.part))
                    .collect::<Vec<_>>()
            )
            .to_string();
            let mut st = dbs.stats.prepare_cached(LIST_SQL).map_err(e)?;
            let all: Vec<Row<Option<String>>> = st
                .query_map(params![home, from, to, MAX_READ as i64, seen], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(e)?
                .flatten()
                .filter(|r| list.iter().any(|c| c.device == r.0 && c.part == r.1))
                .collect();
            let (mut page, more) = page_of(all);
            // The running ones' figures, worked out now.
            let mut out = Vec::with_capacity(page.len());
            for (device, part, start, end, doc) in page.drain(..) {
                let f = match (end, &doc) {
                    (Some(_), Some(d)) => serde_json::from_str(d).unwrap_or_default(),
                    _ => match list.iter().find(|c| c.device == device && c.part == part) {
                        Some(ch) => figures_on(
                            &c2,
                            dbs,
                            &s,
                            ch,
                            (start, end.unwrap_or(now).max(start)),
                            now,
                            None,
                        )?,
                        None => Figures::default(),
                    },
                };
                out.push((device, part, start, end, f));
            }
            Ok((out, more))
        })
        .await?;
    let sessions: Vec<Json> = rows
        .into_iter()
        .map(|(device, part, start, end, f)| {
            let mut v = json!({
                "device": device,
                "part": part,
                "start": format_rfc3339(start),
                "wh": round(f.wh, 1),
            });
            if let Some(end) = end {
                v["end"] = json!(format_rfc3339(end));
            }
            if let Some(x) = f.solar_share {
                v["solar_share"] = json!(round(x, 3));
            }
            if let (Some(c), Some(a), Some(cur)) = (f.cost, f.avg_price, &f.currency) {
                v["cost"] = json!(round(c, 4));
                v["avg_price"] = json!(round(a, 4));
                v["currency"] = json!(cur);
            }
            if let Some(x) = f.co2_g {
                v["co2_g"] = json!(round(x, 1));
                v["hours_missing"] = json!(f.hours_missing.unwrap_or(0));
            }
            if let Some(car) = f.vehicle.filter(|d| seen_cars.contains(d)) {
                v["vehicle"] = json!(car);
            }
            v
        })
        .collect();
    Ok(json!({ "sessions": sessions, "more": more }))
}

/// A session's row: its charger's device and part, its start and end, and
/// what it keeps.
pub type Row<T> = (String, String, i64, Option<i64>, T);

/// A page of rows, newest first: at most [`MAX_PAGE`], never ending between
/// two that started at the same instant (a page of only those holds them
/// all), and whether older ones follow.
pub fn page_of<T>(mut rows: Vec<Row<T>>) -> (Vec<Row<T>>, bool) {
    if rows.len() <= MAX_PAGE {
        return (rows, false);
    }
    let cut = rows[MAX_PAGE].2;
    let keep = rows.iter().take(MAX_PAGE).filter(|r| r.2 != cut).count();
    let keep = if keep == 0 {
        rows.iter().take_while(|r| r.2 == cut).count()
    } else {
        keep
    };
    rows.truncate(keep);
    (rows, true)
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/energy/sessions", get(get_sessions))
}

#[cfg(test)]
#[path = "sessions/tests.rs"]
mod tests;
