//! The household power-down hour (docs/contracts/api.md, "The power-down
//! hour"; architecture.md, "Energy"): an hour, 30 to 120 minutes, that an
//! administrator or one of the home's parents sets for the home, against a
//! baseline of the home's own, with its result afterwards; the team against
//! its own last times, never one person against another.
//!
//! **The home's energy** in a window ([`figures_in`]) is the whole home as
//! `GET /energy` counts it for an administrator ([`home_parts`]), by the
//! parts' roles: its home parts, else its grid parts in a home with no
//! solar and no battery part, else the parts that use energy at the top of
//! the device tree. A
//! meter is read from its 5-minute rows, and from the hourly rows that stand
//! for them where they are no longer kept (history.rs, `read_series`); an
//! estimate from its hourly figures (estimates are kept by the hour); a
//! constant estimate by its watts. A row that covers the window in part
//! counts by the share of its time inside it.
//!
//! **The baseline** ([`baseline`]): the median of that energy in the same
//! local clock window, as long, on the latest [`BASELINE_DAYS`] days of the
//! same type (Monday to Friday, or Saturday and Sunday) before the window's
//! day whose window has ended, a day the home spent at least half of its
//! window in Holiday or Away (presence/modes.rs), one with no readings and
//! one with a power-down hour of its own left out; known from [`MIN_DAYS`].
//! Worked out when an hour is set and again, for good, [`REMIND`] before it
//! starts.
//!
//! **The timer** ([`next_due`], [`due`], on `commands::deadlines`): at
//! [`REMIND`] before the start the baseline is fixed and everyone who lives
//! in the home told; at [`SETTLE`] after the end the result is worked out,
//! kept and told; [`KEEP`] after the end the hour goes. Each change is
//! written before anything is told. `home.db`'s `energy_power_down` keeps a
//! row per hour, its document written a field at a time once it exists, so
//! that no write undoes another's.
//!
//! **Stars** go through one function, [`give_stars`], the power hunt's path.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::headline::direction;
use super::roles::Role;
use super::usual::{self, AWAY};
use super::{
    Counted, Hours as HourFigures, How, added, always_on, first_stored_hour, gather, hourly_wh, round,
};
use super::{digest_words, power_down_words as words};
use crate::api::{ApiError, Auth, Body, Principal, R, created, ok};
use crate::core::{Core, lock};
use crate::db::Dbs;
use crate::history::{self, History};
use crate::model::{Model, Right, Rights};
use crate::presence::modes;

/// The shortest and the longest window, in minutes.
pub const MIN_MINUTES: i64 = 30;
pub const MAX_MINUTES: i64 = 120;
/// A start and a length are on whole 5 minutes.
const STEP: i64 = 5 * MINUTE;
/// A 5-minute row's period.
const FIVE_MIN: i64 = 5 * MINUTE;
/// A start is at least this far ahead ...
pub const LEAD: i64 = 30 * MINUTE;
/// ... and at most this far.
pub const AHEAD: i64 = 7 * DAY;
/// The days of the same type a baseline looks at, the latest first.
pub const BASELINE_DAYS: usize = 10;
/// The fewest days a baseline is known from.
pub const MIN_DAYS: usize = 3;
/// How far back the days of a baseline are looked for: ten weekend days
/// are five weeks.
const LOOK_BACK_DAYS: i64 = 70;
/// Before its start the baseline is fixed and everyone told.
pub const REMIND: i64 = 10 * MINUTE;
/// After its end, for the rows to arrive, the result is worked out.
pub const SETTLE: i64 = 10 * MINUTE;
/// An hour is kept this long after its end: 13 months.
pub const KEEP: i64 = 396 * DAY;
/// A result worked out later than this after the end (the hub was off) is
/// kept and not told.
const TOLD_LATE: i64 = DAY;
/// The hours that ended in an answer, at most.
pub const LAST: usize = 12;
/// Who takes part, at most.
pub const MAX_JOINED: usize = 50;
/// The most stars each child gets.
pub const MAX_STARS: u8 = 10;
/// The cause of what is told.
pub const CAUSE_ID: &str = "energy_power_down";
/// The format of a row's document.
const FORMAT: u32 = 1;
/// After a failure the timer tries again after this.
const RETRY_MS: i64 = MINUTE;
/// Before this the clock was never set (2026-01-01): nothing is due.
const CLOCK_FLOOR_MS: i64 = crate::chat::todo::CLOCK_FLOOR_MS;

// ------------------------------------------------------------------ what is kept

/// A baseline: the median day's energy, measured and estimated, how many
/// days it rests on, and while it is not known when it will be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    #[serde(default)]
    pub measured_wh: f64,
    #[serde(default)]
    pub estimated_wh: f64,
    pub days: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_from: Option<i64>,
}

impl Baseline {
    pub fn known(&self) -> bool {
        self.days >= MIN_DAYS
    }

    pub fn wh(&self) -> f64 {
        self.measured_wh + self.estimated_wh
    }

    /// As the contract gives it (`EnergyPowerDownBaseline`).
    pub fn json(&self) -> Json {
        let mut v = json!({ "days": self.days });
        if self.known() {
            v["measured_wh"] = json!(round(self.measured_wh, 1));
            v["estimated_wh"] = json!(round(self.estimated_wh, 1));
        } else if let Some(k) = self.known_from {
            v["known_from"] = json!(format_rfc3339(k));
        }
        v
    }
}

/// Stars given: on which list, how many each, when and by whom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Given {
    pub list: String,
    pub stars: u8,
    pub at: i64,
    pub by: String,
}

/// One power-down hour, as `home.db` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hour {
    pub format: u32,
    pub id: String,
    pub home: String,
    pub start: i64,
    pub minutes: i64,
    pub by: String,
    pub set_at: i64,
    pub baseline: Baseline,
    /// The baseline was worked out again and fixed, [`REMIND`] before the
    /// start (or later, when the hub was off then).
    #[serde(default)]
    pub fixed: bool,
    /// Everyone was told it starts soon.
    #[serde(default)]
    pub reminded: bool,
    /// The children who took part.
    #[serde(default)]
    pub joined: Vec<String>,
    /// Its result was worked out (none when nothing had readings).
    #[serde(default)]
    pub closed: bool,
    /// Its result, as the contract gives it (`EnergyPowerDownHour.result`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Json>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<Given>,
}

impl Hour {
    pub fn end(&self) -> i64 {
        self.start + self.minutes * MINUTE
    }

    /// Coming or running at `now`.
    fn open(&self, now: i64) -> bool {
        now < self.end()
    }

    fn state(&self, now: i64) -> &'static str {
        if now < self.start {
            "coming"
        } else if now < self.end() {
            "running"
        } else {
            "ended"
        }
    }

    /// A child may say "I took part": from its start until its result.
    fn joinable(&self, now: i64) -> bool {
        self.start <= now && !self.closed
    }

    /// Its result says the home used less than usual.
    fn saved(&self) -> bool {
        self.result.as_ref().is_some_and(|r| r["direction"] == "less")
    }

    /// When the timer next has something to do for it.
    fn due(&self) -> i64 {
        let mut at = self.end() + KEEP;
        if !self.fixed {
            at = at.min(self.start - REMIND);
        }
        if !self.closed {
            at = at.min(self.end() + SETTLE);
        }
        at
    }
}

/// Every home's hours, on the model, read from `home.db` at start.
#[derive(Debug, Default)]
pub struct Hours {
    /// Each home's, the oldest first.
    homes: BTreeMap<String, Vec<Hour>>,
    /// The homes whose hour is being set, called off or given its stars.
    busy: BTreeSet<String>,
    /// The timer runs, or tries again then.
    running: bool,
    retry: Option<i64>,
}

impl Hours {
    /// A home's hours go: it is removed or moves away.
    pub fn remove(&mut self, home: &str) {
        self.homes.remove(home);
    }

    fn of(&self, home: &str) -> &[Hour] {
        self.homes.get(home).map_or(&[], Vec::as_slice)
    }

    /// The hour coming or running at `now`.
    fn open(&self, home: &str, now: i64) -> Option<&Hour> {
        self.of(home).iter().rev().find(|h| h.open(now))
    }

    fn get_mut(&mut self, home: &str, id: &str) -> Option<&mut Hour> {
        self.homes.get_mut(home)?.iter_mut().find(|h| h.id == id)
    }

    fn put(&mut self, h: Hour) {
        let v = self.homes.entry(h.home.clone()).or_default();
        v.push(h);
        v.sort_by_key(|x| x.start);
    }

    fn take(&mut self, home: &str, id: &str) {
        if let Some(v) = self.homes.get_mut(home) {
            v.retain(|h| h.id != id);
        }
    }
}

/// Every home's hours from `home.db`; a document that does not read, or of
/// a newer format, is passed over and said.
pub fn load(home: &Connection) -> Result<Hours, String> {
    let mut st = home
        .prepare("SELECT doc FROM energy_power_down")
        .map_err(|e| e.to_string())?;
    let docs: Vec<String> = st
        .query_map([], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let mut out = Hours::default();
    for d in docs {
        match serde_json::from_str::<Hour>(&d) {
            Ok(h) if h.format <= FORMAT => out.put(h),
            Ok(h) => tracing::warn!(
                "energy_power_down {}: format {} is newer than this program's",
                h.id,
                h.format
            ),
            Err(e) => tracing::warn!("energy_power_down: a row does not read: {e}"),
        }
    }
    Ok(out)
}

/// Removes a home's hours from `home.db`: its home is removed or moves away.
pub fn forget(conn: &Connection, home: &str) -> Result<(), String> {
    conn.execute("DELETE FROM energy_power_down WHERE home = ?1", params![home])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn insert(core: &Core, h: &Hour) -> Result<(), String> {
    let (id, home, ends, doc) = (
        h.id.clone(),
        h.home.clone(),
        h.end(),
        serde_json::to_string(h).map_err(|e| e.to_string())?,
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO energy_power_down (id, home, ends, doc) VALUES (?1, ?2, ?3, ?4)",
                    params![id, home, ends, doc],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}

/// Writes some fields of an hour's document, the rest as stored; nothing
/// for an hour no longer there.
async fn store(core: &Core, id: &str, fields: Vec<(&'static str, Json)>) -> Result<(), String> {
    let id = id.to_owned();
    core.db
        .call(move |dbs| {
            let mut sql = String::from("UPDATE energy_power_down SET doc = json_set(doc");
            let mut args: Vec<String> = vec![id];
            for (k, v) in &fields {
                args.push(format!("$.{k}"));
                args.push(v.to_string());
                sql.push_str(&format!(", ?{}, json(?{})", args.len() - 1, args.len()));
            }
            sql.push_str(") WHERE id = ?1");
            dbs.home
                .execute(&sql, rusqlite::params_from_iter(args.iter()))
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}

async fn delete(core: &Core, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM energy_power_down WHERE id = ?1", params![id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}

// ------------------------------------------------------------------ the home's energy

/// The home's energy in a window, measured and estimated, and whether
/// anything it counts (but a constant estimate) has readings in it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Figure {
    pub measured_wh: f64,
    pub estimated_wh: f64,
    pub data: bool,
}

impl Figure {
    pub fn wh(&self) -> f64 {
        self.measured_wh + self.estimated_wh
    }
}

/// An administrator of `home`, as `GET /energy` counts the home for one.
fn administrator(m: &Model, home: &str) -> Principal {
    Principal {
        person: String::new(),
        rights: Rights::administrator(),
        read_all: false,
        token: String::new(),
        kind: "signed_in_device".to_owned(),
        home: home.to_owned(),
        installation: Right::None,
        building: m.building.on,
    }
}

/// The parts the home's energy is counted from, by their effective roles
/// as `GET /energy` counts the home for an administrator (energy/roles.rs):
/// its home parts when it has any, else its grid parts in a home with no
/// solar and no battery part (with them the grid's energy is not the
/// home's), else the parts that use energy at the top of the device tree.
pub(super) fn home_parts(m: &Model, home: &str) -> Vec<Counted> {
    let counted = gather(m, &administrator(m, home), None).counted;
    // Whether `c` is the part `r` names: the part itself, or the helper
    // that counts it.
    let is = |c: &Counted, r: &super::roles::PartRef| {
        (c.device == r.device && c.part == r.part)
            || c.counts
                .as_ref()
                .is_some_and(|(d, p)| *d == r.device && *p == r.part)
    };
    // Each role's top level: a part inside a part of its own role counts in
    // that one.
    let top_of = |list: Vec<&Counted>| -> Vec<Counted> {
        list.iter()
            .filter(|c| !c.parent.as_ref().is_some_and(|p| list.iter().any(|u| is(u, p))))
            .map(|c| (*c).clone())
            .collect()
    };
    let of = |r: Role| -> Vec<Counted> { top_of(counted.iter().filter(|c| c.role == r).collect()) };
    let homes = of(Role::Home);
    if !homes.is_empty() {
        return homes;
    }
    let grid = of(Role::Grid);
    if !grid.is_empty()
        && !counted
            .iter()
            .any(|c| matches!(c.role, Role::Solar | Role::Battery))
    {
        return grid;
    }
    top_of(counted.iter().filter(|c| c.role.uses()).collect())
}

/// Whether any of the parts has readings of its own: a meter's, an
/// estimate's time on (a constant estimate has none).
fn readable(parts: &[Counted]) -> bool {
    parts
        .iter()
        .any(|c| c.value.is_some() && !matches!(c.how, How::Constant { .. }))
}

/// The share of a row's time, from `start` for `len` and up to `now`, that
/// is inside the window from `a` to `b`.
fn share_in(start: i64, len: i64, (a, b): (i64, i64), now: i64) -> f64 {
    let end = (start + len).min(now);
    if end <= start {
        return 0.0;
    }
    let inside = end.min(b) - start.max(a);
    if inside <= 0 {
        0.0
    } else {
        inside as f64 / (end - start) as f64
    }
}

/// The whole hour that holds `t`, and the first at or after it.
fn floor_hour(t: i64) -> i64 {
    t - t.rem_euclid(HOUR)
}

fn ceil_hour(t: i64) -> i64 {
    t + (HOUR - t.rem_euclid(HOUR)) % HOUR
}

/// The home's energy in each window, of `parts`, read on the database
/// thread: the rows stored and what is not written yet together.
pub(super) fn figures_in(
    dbs: &Dbs,
    shared: &Mutex<History>,
    parts: &[Counted],
    windows: &[(i64, i64)],
    now: i64,
) -> Result<Vec<Figure>, String> {
    let mut out = vec![Figure::default(); windows.len()];
    for c in parts {
        // A helper on a part with a meter of its own counts up to that
        // meter's first hour, as `GET /energy` counts it.
        let until = match c.until_meter {
            Some(v) => {
                let newer = lock(shared).unwritten(v, true);
                first_stored_hour(&dbs.stats, v)?
                    .into_iter()
                    .chain(newer.ended.iter().map(|r| r.start))
                    .chain(newer.running.map(|r| r.start))
                    .min()
            }
            None => None,
        };
        for (k, &(a, b)) in windows.iter().enumerate() {
            // Within its own hours: a meter replaced counts before the
            // swap's hour, the one that replaced it from it.
            let b = until.map_or(b, |u| b.min(u));
            let b = c.until_hour.map_or(b, |u| b.min(u));
            let a = c.from_hour.map_or(a, |f| a.max(f));
            if b <= a {
                continue;
            }
            let f = &mut out[k];
            match c.how {
                How::Meter => {
                    let Some(v) = c.value else { continue };
                    let read =
                        history::read_series(dbs, shared, v, (a - HOUR, b - 1), false, history::MAX_POINTS)?;
                    let kept = read.hourly_before;
                    for r in read.rows {
                        let len = if kept.is_some_and(|k| r.start < k) {
                            HOUR
                        } else {
                            FIVE_MIN
                        };
                        let s = share_in(r.start, len, (a, b), now);
                        if s > 0.0 {
                            f.data = true;
                            f.measured_wh += r.sum.unwrap_or(0.0).max(0.0) * s;
                        }
                    }
                }
                How::Estimate { .. } => {
                    let (from, to) = (floor_hour(a), ceil_hour(b));
                    let hours: HourFigures = match c.value {
                        Some(v) => {
                            let stored =
                                history::read_stats(dbs, v, from, to - 1, true, history::MAX_POINTS)?.rows;
                            added(Some(&stored), lock(shared).on_time_rows(v, now))
                        }
                        None => HourFigures::new(),
                    };
                    if hours
                        .range(super::span(from, to))
                        .any(|(h, _)| share_in(*h, HOUR, (a, b), now) > 0.0)
                    {
                        f.data = true;
                    }
                    for (h, wh) in hourly_wh(c, &hours, from, to, now) {
                        f.estimated_wh += wh * share_in(h, HOUR, (a, b), now);
                    }
                }
                How::Constant { watts } => {
                    let (x, y) = (a.max(c.since), b.min(now));
                    if y > x {
                        f.estimated_wh += watts * (y - x) as f64 / HOUR as f64;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The home's energy in one window at `now`.
async fn figure(core: &Arc<Core>, home: &str, w: (i64, i64), now: i64) -> Result<Figure, String> {
    let parts = home_parts(&lock(&core.model), home);
    let shared = core.history.clone();
    let mut f = core
        .db
        .call(move |dbs| figures_in(dbs, &shared, &parts, &[w], now))
        .await?;
    Ok(f.pop().unwrap_or_default())
}

// ------------------------------------------------------------------ the baseline

/// Whether a local day is Saturday or Sunday.
fn weekend(day: i64) -> bool {
    matches!(homesm_base::time::weekday(day), 0 | 6)
}

/// The window on local day `day` from the local clock time `clock`,
/// `minutes` long: a clock time the clocks skip that day is the first
/// moment after it, one that comes twice its first (usual.rs, `moment`).
pub(super) fn window_on(tz: &TimeZone, day: i64, clock: i64, minutes: i64) -> (i64, i64) {
    let a = usual::moment(tz, day, Some(clock));
    (a, a + minutes * MINUTE)
}

/// The days a window from `start` rests on at `now`: the latest
/// [`BASELINE_DAYS`] days of its type before its day whose window ended by
/// `now`, the newest first, with their windows.
pub(super) fn candidates(tz: &TimeZone, start: i64, minutes: i64, now: i64) -> Vec<(i64, (i64, i64))> {
    let day = tz.local_day(start);
    let clock = usual::clock_of(tz, start);
    let mut out = Vec::new();
    for d in (day - LOOK_BACK_DAYS..day).rev() {
        if out.len() >= BASELINE_DAYS {
            break;
        }
        if weekend(d) != weekend(day) {
            continue;
        }
        let w = window_on(tz, d, clock, minutes);
        if w.1 <= now {
            out.push((d, w));
        }
    }
    out
}

/// The median of the days' figures, split into measured and estimated as
/// the middle day is (the mean of the two middle days with an even number).
fn median_of(days: &[Figure]) -> Baseline {
    let mut by: Vec<&Figure> = days.iter().collect();
    by.sort_by(|a, b| a.wh().total_cmp(&b.wh()));
    let n = by.len();
    let middle: &[&Figure] = if n % 2 == 1 {
        &by[n / 2..=n / 2]
    } else {
        &by[n / 2 - 1..=n / 2]
    };
    let mean = |f: fn(&Figure) -> f64| middle.iter().map(|x| f(x)).sum::<f64>() / middle.len() as f64;
    Baseline {
        measured_wh: mean(|f| f.measured_wh),
        estimated_wh: mean(|f| f.estimated_wh),
        days: n,
        known_from: None,
    }
}

/// The baseline of a window of `home` from `start`, `minutes` long, at
/// `now`: the median of the home's energy in the same window on the days it
/// rests on ([`candidates`]), but a day the home spent at least half of its
/// window in Holiday or Away, one with no readings in its window and one
/// with a power-down hour of the home in it (but `skip`, the hour itself).
/// While fewer than [`MIN_DAYS`]: when it will be, if every day from now
/// has readings and is spent at home; never while nothing the home counts
/// has readings of its own.
pub(super) async fn baseline(
    core: &Arc<Core>,
    home: &str,
    (start, minutes): (i64, i64),
    now: i64,
    skip: Option<&str>,
) -> Result<Baseline, ApiError> {
    let (tz, parts, own) = {
        let m = lock(&core.model);
        let own: Vec<(i64, i64)> = m
            .power_down
            .of(home)
            .iter()
            .filter(|h| Some(h.id.as_str()) != skip)
            .map(|h| (h.start, h.end()))
            .collect();
        (m.tz_of(home).clone(), home_parts(&m, home), own)
    };
    if !readable(&parts) {
        return Ok(Baseline::default());
    }
    let has_own = |w: (i64, i64)| own.iter().any(|o| o.0 < w.1 && w.0 < o.1);
    let days = candidates(&tz, start, minutes, now);
    let mut windows: Vec<(i64, i64)> = Vec::new();
    if let (Some(first), Some(last)) = (days.last(), days.first()) {
        let (h, from, to) = (home.to_owned(), first.1.0, last.1.1);
        let changes = core.db.call(move |dbs| modes::read(dbs, &h, from, to)).await?;
        windows = days
            .iter()
            .map(|d| d.1)
            .filter(|w| modes::away_share(&changes, w.0, w.1) < AWAY && !has_own(*w))
            .collect();
    }
    let shared = core.history.clone();
    let figures = core
        .db
        .call(move |dbs| figures_in(dbs, &shared, &parts, &windows, now))
        .await?;
    let kept: Vec<Figure> = figures.into_iter().filter(|f| f.data).collect();
    if kept.len() >= MIN_DAYS {
        return Ok(median_of(&kept));
    }
    // The days of the type still to come, each counted as it will be once
    // its window ends: the one that makes the third.
    let clock = usual::clock_of(&tz, start);
    let need = MIN_DAYS - kept.len();
    let today = tz.local_day(now);
    let known_from = (today - 1..today + LOOK_BACK_DAYS)
        .filter(|d| weekend(*d) == weekend(tz.local_day(start)))
        .map(|d| window_on(&tz, d, clock, minutes))
        .filter(|w| w.1 > now && !has_own(*w))
        .nth(need - 1)
        .map(|w| w.1);
    Ok(Baseline {
        measured_wh: 0.0,
        estimated_wh: 0.0,
        days: kept.len(),
        known_from,
    })
}

// ------------------------------------------------------------------ the result

/// The window's mean price per kWh in the home's currency, each minute at
/// its hour's price as `GET /energy` takes it: the home's tariff in force
/// that hour (tariffs.rs: a fixed price, a time-of-use band, a device's
/// hourly price); none without tariffs, or with no minute priced.
async fn window_price(
    core: &Arc<Core>,
    home: &str,
    (a, b): (i64, i64),
    now: i64,
) -> Result<Option<(f64, String)>, ApiError> {
    let (tz, pricing, devices) = {
        let m = lock(&core.model);
        let tz = m.tz_of(home).clone();
        let pricing = always_on::home_price(&m, home, &tz);
        (tz, pricing, super::price_devices(&m, home))
    };
    let window = (floor_hour(a), ceil_hour(b));
    let Some(pr) = always_on::priced(core, home, &tz, pricing, devices, window, now).await? else {
        return Ok(None);
    };
    let (mut sum, mut weight, mut hour) = (0.0, 0i64, floor_hour(a));
    while hour < b {
        let inside = (hour + HOUR).min(b) - hour.max(a);
        if let Some((price, _)) = pr.at(hour) {
            sum += inside as f64 * price;
            weight += inside;
        }
        hour += HOUR;
    }
    Ok((weight > 0).then(|| (sum / weight as f64, pr.currency.clone())))
}

/// An hour's result at `now` (`EnergyPowerDownHour.result`): none when
/// nothing the home counts had readings in its window.
async fn outcome(core: &Arc<Core>, h: &Hour, now: i64) -> Result<Option<Json>, ApiError> {
    let w = (h.start, h.end());
    let f = figure(core, &h.home, w, now).await?;
    if !f.data {
        return Ok(None);
    }
    let base = h.baseline.wh();
    let saved = base - f.wh();
    let share = (base > 0.0).then(|| round(saved / base, 4));
    let dir = match share {
        Some(s) => direction(-s),
        None if f.wh() <= 0.0 => "about",
        None => "more",
    };
    let mut r = json!({
        "measured_wh": round(f.measured_wh, 1),
        "estimated_wh": round(f.estimated_wh, 1),
        "saved_wh": round(saved, 1),
        "direction": dir,
    });
    if let Some(s) = share {
        r["share"] = json!(s);
    }
    if let Some((price, currency)) = window_price(core, &h.home, w, now).await? {
        r["saved_cost"] = json!(round(saved / 1000.0 * price, 4));
        r["price"] = json!(round(price, 4));
        r["currency"] = json!(currency);
    }
    Ok(Some(r))
}

/// While it runs: the home's energy from its start to `now`, and the
/// baseline by the same minute.
async fn so_far(core: &Arc<Core>, h: &Hour, now: i64) -> Result<Json, ApiError> {
    let f = figure(core, &h.home, (h.start, now), now).await?;
    let share = (now - h.start) as f64 / (h.end() - h.start) as f64;
    Ok(json!({
        "measured_wh": round(f.measured_wh, 1),
        "estimated_wh": round(f.estimated_wh, 1),
        "baseline_wh": round(h.baseline.wh() * share.clamp(0.0, 1.0), 1),
        "as_of": format_rfc3339(now),
    }))
}

// ------------------------------------------------------------------ who

/// Whether the reader sets and calls off hours: whoever may lead a power
/// hunt, by the hunt's own rule (energy/hunt.rs, `may_lead`): an
/// administrator or a parent, never from a wall panel.
async fn may_set(core: &Core, p: &Principal) -> bool {
    super::hunt::may_lead(core, p, super::hunt::on_panel(core, p).await)
}

async fn need_set(core: &Core, p: &Principal) -> Result<(), ApiError> {
    if may_set(core, p).await {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only an administrator or one of the home's parents sets a power-down hour",
        ))
    }
}

/// The home's lists with rewards that `p` may configure, by id and name:
/// where the power hunt's stars may go too (`lists::more::with_rewards`,
/// `hunt::star_lists`).
async fn star_lists(core: &Core, p: &Principal) -> Result<Vec<Json>, ApiError> {
    let with_rewards = crate::lists::more::with_rewards(core);
    Ok(super::hunt::star_lists(&lock(&core.model), p, &with_rewards))
}

/// One star for every 10 % saved, at least 1, at most [`MAX_STARS`].
fn suggested(h: &Hour) -> u8 {
    let share = h.result.as_ref().and_then(|r| r["share"].as_f64()).unwrap_or(0.0);
    ((share * 10.0).floor() as i64).clamp(1, i64::from(MAX_STARS)) as u8
}

// ------------------------------------------------------------------ the answer

/// One hour as `p` takes part in it (`EnergyPowerDownHour`): `lead`, the
/// reader may set one; `newest`, it is the newest hour with a result, whose
/// stars may be given.
fn hour_json(p: &Principal, lead: bool, h: &Hour, now: i64, newest: bool, lists: &[Json]) -> Json {
    let mut v = json!({
        "id": h.id,
        "state": h.state(now),
        "start": format_rfc3339(h.start),
        "end": format_rfc3339(h.end()),
        "minutes": h.minutes,
        "baseline": h.baseline.json(),
        "team": h.joined.len(),
        "took_part": h.joined.contains(&p.person),
    });
    if lead {
        v["by"] = json!(h.by);
        v["joined"] = json!(h.joined);
    }
    if let Some(r) = &h.result {
        v["result"] = r.clone();
    }
    match &h.stars {
        Some(g) => {
            let mut s = json!({ "stars": g.stars, "at": format_rfc3339(g.at) });
            if lead {
                s["list"] = json!(g.list);
            }
            v["stars"] = s;
        }
        None if newest && h.saved() && h.by == p.person && !h.joined.is_empty() => {
            v["suggested_stars"] = json!(suggested(h));
            v["star_lists"] = json!(lists);
        }
        None => {}
    }
    v
}

/// The home's hours as `p` takes part in them (`EnergyPowerDown`).
async fn read(core: &Arc<Core>, p: &Principal) -> Result<Json, ApiError> {
    let now = now_ms();
    let lead = may_set(core, p).await;
    let panel = crate::panels::people_of(core, &p.home).await.contains(&p.person);
    let (takes, running, wants_lists) = {
        let m = lock(&core.model);
        let takes = panel || crate::presence::sees_household(&m, &p.home, p);
        let t = &m.power_down;
        let running = t.open(&p.home, now).filter(|h| h.start <= now).cloned();
        let newest = t.of(&p.home).iter().rev().find(|h| h.result.is_some());
        let wants = newest
            .is_some_and(|h| h.saved() && h.stars.is_none() && h.by == p.person && !h.joined.is_empty());
        (takes, running, wants)
    };
    if !takes {
        return Ok(json!({ "may_set": lead, "last": [] }));
    }
    let so_far = match &running {
        Some(h) => Some(so_far(core, h, now).await?),
        None => None,
    };
    let lists = if wants_lists {
        star_lists(core, p).await?
    } else {
        Vec::new()
    };
    let m = lock(&core.model);
    let hours = m.power_down.of(&p.home);
    let newest = hours
        .iter()
        .rev()
        .find(|h| h.result.is_some())
        .map(|h| h.id.as_str());
    let of = |h: &Hour| hour_json(p, lead, h, now, newest == Some(h.id.as_str()), &lists);
    let mut v = json!({ "may_set": lead });
    if let Some(h) = hours.iter().rev().find(|h| h.open(now)) {
        let mut x = of(h);
        if let Some(s) = so_far.filter(|_| running.as_ref().is_some_and(|r| r.id == h.id)) {
            x["so_far"] = s;
        }
        v["hour"] = x;
    }
    v["last"] = hours
        .iter()
        .rev()
        .filter(|h| !h.open(now))
        .take(LAST)
        .map(of)
        .collect();
    Ok(v)
}

async fn get_hours(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    ok(read(&core, &p).await?)
}

// ------------------------------------------------------------------ set, call off

fn check_minutes(minutes: i64) -> Result<(), ApiError> {
    if (MIN_MINUTES..=MAX_MINUTES).contains(&minutes) && minutes % 5 == 0 {
        Ok(())
    } else {
        Err(ApiError::invalid("/minutes", "30 to 120 minutes, in steps of 5"))
    }
}

fn start_of(s: &str) -> Result<i64, ApiError> {
    let t = parse_rfc3339(s).ok_or_else(|| ApiError::invalid("/start", "an RFC 3339 instant is needed"))?;
    if t.rem_euclid(STEP) != 0 {
        return Err(ApiError::invalid("/start", "a start on whole 5 minutes"));
    }
    Ok(t)
}

/// What `GET /energy/power-down/baseline` is asked.
#[derive(Deserialize)]
struct BaselineQuery {
    start: String,
    minutes: i64,
}

async fn get_baseline(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<BaselineQuery>) -> R {
    need_set(&core, &p).await?;
    check_minutes(q.minutes)?;
    let start = start_of(&q.start)?;
    ok(baseline(&core, &p.home, (start, q.minutes), now_ms(), None)
        .await?
        .json())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewHour {
    start: String,
    minutes: i64,
}

/// Marks a home busy, unless it is: then `409`.
fn hold(core: &Core, home: &str) -> Result<(), ApiError> {
    if lock(&core.model).power_down.busy.insert(home.to_owned()) {
        Ok(())
    } else {
        Err(ApiError::conflict("the home's power-down hour is being changed"))
    }
}

fn release(core: &Core, home: &str) {
    lock(&core.model).power_down.busy.remove(home);
}

async fn set(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<NewHour>) -> R {
    need_set(&core, &p).await?;
    check_minutes(b.minutes)?;
    let start = start_of(&b.start)?;
    let now = now_ms();
    if start < now + LEAD {
        return Err(ApiError::invalid("/start", "a start at least 30 minutes ahead"));
    }
    if start > now + AHEAD {
        return Err(ApiError::invalid("/start", "a start at most 7 days ahead"));
    }
    if lock(&core.model).power_down.open(&p.home, now).is_some() {
        return Err(ApiError::conflict("a power-down hour is set already"));
    }
    hold(&core, &p.home)?;
    // In a task of its own: a client that goes away never leaves the home
    // marked busy.
    let (c, home, by) = (core.clone(), p.home.clone(), p.person.clone());
    let made = tokio::spawn(async move {
        let r = set_hour(&c, &home, &by, (start, b.minutes), now).await;
        release(&c, &home);
        r
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    tell_all(&core, &made, Told::Set, now);
    created(read(&core, &p).await?)
}

async fn set_hour(
    core: &Arc<Core>,
    home: &str,
    by: &str,
    (start, minutes): (i64, i64),
    now: i64,
) -> Result<Hour, ApiError> {
    if lock(&core.model).power_down.open(home, now).is_some() {
        return Err(ApiError::conflict("a power-down hour is set already"));
    }
    let base = baseline(core, home, (start, minutes), now, None).await?;
    if !base.known() {
        let mut e = ApiError::conflict("the baseline of this window is not known yet");
        e.field = Some("/start".into());
        return Err(e);
    }
    let h = Hour {
        format: FORMAT,
        id: homesm_base::ids::new("pd_"),
        home: home.to_owned(),
        start,
        minutes,
        by: by.to_owned(),
        set_at: now,
        baseline: base,
        fixed: false,
        reminded: false,
        joined: Vec::new(),
        closed: false,
        result: None,
        stars: None,
    };
    insert(core, &h).await?;
    lock(&core.model).power_down.put(h.clone());
    core.wake.notify_one();
    Ok(h)
}

async fn cancel(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    need_set(&core, &p).await?;
    let now = now_ms();
    let h = lock(&core.model)
        .power_down
        .open(&p.home, now)
        .filter(|h| now < h.start)
        .cloned()
        .ok_or_else(|| ApiError::conflict("no power-down hour is coming"))?;
    hold(&core, &p.home)?;
    let (c, home, id) = (core.clone(), p.home.clone(), h.id.clone());
    tokio::spawn(async move {
        let r = delete(&c, &id).await;
        if r.is_ok() {
            lock(&c.model).power_down.take(&home, &id);
        }
        release(&c, &home);
        r
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    tell_all(&core, &h, Told::Off, now);
    ok(read(&core, &p).await?)
}

// ------------------------------------------------------------------ taking part, stars

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    #[serde(default)]
    who: Option<String>,
}

async fn join(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Join>) -> R {
    let panel = crate::panels::people_of(&core, &p.home).await.contains(&p.person);
    let now = now_ms();
    let changed = {
        let mut m = lock(&core.model);
        let who = match b.who {
            Some(w) => {
                if !panel {
                    return Err(ApiError::forbidden(
                        "only a wall panel's own person names who takes part",
                    ));
                }
                if !(crate::api::listed(&m, &p, true, &w)
                    && crate::calendars::kids::is_child(&m, &p.home, &w))
                {
                    return Err(ApiError::invalid("/who", "a child of the home"));
                }
                w
            }
            None => {
                if !crate::calendars::kids::is_child(&m, &p.home, &p.person) {
                    return Err(ApiError::forbidden("only a child of the home takes part"));
                }
                p.person.clone()
            }
        };
        let Some(h) = m
            .power_down
            .homes
            .get_mut(&p.home)
            .and_then(|v| v.iter_mut().rev().find(|h| h.joinable(now)))
        else {
            return Err(ApiError::conflict(
                "no power-down hour runs or waits for its result",
            ));
        };
        if h.joined.contains(&who) {
            None
        } else if h.joined.len() >= MAX_JOINED {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "at most 50 take part",
            ));
        } else {
            h.joined.push(who);
            Some((h.id.clone(), h.joined.clone()))
        }
    };
    if let Some((id, joined)) = changed {
        store(&core, &id, vec![("joined", json!(joined))]).await?;
    }
    ok(read(&core, &p).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stars {
    list: String,
    stars: u8,
}

async fn stars(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Stars>) -> R {
    if !(1..=MAX_STARS).contains(&b.stars) {
        return Err(ApiError::invalid("/stars", "1 to 10 stars"));
    }
    let (id, gifts) = {
        let m = lock(&core.model);
        let is_list = m
            .devices
            .get(&b.list)
            .is_some_and(|d| d.module == crate::lists::MODULE && d.home == p.home);
        if !is_list || p.device_right(&m, &b.list) < Right::See {
            return Err(ApiError::not_found("list"));
        }
        if p.device_right(&m, &b.list) < Right::Configure {
            return Err(ApiError::forbidden(
                "only someone who may configure the list gives its stars",
            ));
        }
        let Some(h) = m.power_down.of(&p.home).iter().rev().find(|h| h.result.is_some()) else {
            return Err(ApiError::conflict("no power-down hour has a result yet"));
        };
        if h.by != p.person {
            return Err(ApiError::forbidden(
                "only the person who set the power-down hour gives its stars",
            ));
        }
        if !h.saved() {
            return Err(ApiError::conflict(
                "the home used no less than usual in its last power-down hour",
            ));
        }
        if h.stars.is_some() || m.power_down.busy.contains(&p.home) {
            return Err(ApiError::conflict(
                "this power-down hour's stars are given already",
            ));
        }
        let gifts: Vec<(String, u32)> = h
            .joined
            .iter()
            .filter(|c| {
                m.people.contains_key(*c)
                    && crate::api::of_home(&m, &p, c)
                    && crate::calendars::kids::is_child(&m, &p.home, c)
            })
            .map(|c| (c.clone(), u32::from(b.stars)))
            .collect();
        if gifts.is_empty() {
            return Err(ApiError::conflict(
                "no child took part in the last power-down hour",
            ));
        }
        (h.id.clone(), gifts)
    };
    hold(&core, &p.home)?;
    let given = Given {
        list: b.list.clone(),
        stars: b.stars,
        at: now_ms(),
        by: p.person.clone(),
    };
    let (c, home) = (core.clone(), p.home.clone());
    let cause = Cause::new(CauseBy::Person, &p.person);
    tokio::spawn(async move {
        let mark = json!(given);
        let id2 = id.clone();
        let r = give_stars(&c, &given.list, &gifts, &cause, move |conn| {
            conn.execute(
                "UPDATE energy_power_down SET doc = json_set(doc, '$.stars', json(?2)) WHERE id = ?1",
                params![id2, mark.to_string()],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        })
        .await;
        {
            let mut m = lock(&c.model);
            m.power_down.busy.remove(&home);
            if r.is_ok()
                && let Some(h) = m.power_down.get_mut(&home, &id)
            {
                h.stars = Some(given);
            }
        }
        r
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    ok(read(&core, &p).await?)
}

/// Gives each child of `gifts` their stars on `list`, with `with`'s write
/// (the hour marked given) in the same transaction, then tells each child:
/// the power hunt's path, `lists::more::give_stars_to`, so that either
/// nothing was given or the hour says it was, and a retry is always safe.
async fn give_stars(
    core: &Arc<Core>,
    list: &str,
    gifts: &[(String, u32)],
    cause: &Cause,
    with: impl FnOnce(&Connection) -> Result<(), String> + Send + 'static,
) -> Result<(), ApiError> {
    crate::lists::more::give_stars_to(core, list, gifts, cause, with).await
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/power-down", get(get_hours).post(set).delete(cancel))
        .route("/energy/power-down/baseline", get(get_baseline))
        .route("/energy/power-down/join", post(join))
        .route("/energy/power-down/stars", post(stars))
}

// ------------------------------------------------------------------ telling

/// What everyone who lives in the home is told.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Told {
    Set,
    Off,
    Soon,
    Result,
}

/// Tells everyone who lives in the hour's home, Young ones too and no
/// guest, in their language: in their notifications and on their outside
/// channels. "Show me" opens the Energy page, but for a Young one, whose
/// place for it is the Kids view.
fn tell_all(core: &Arc<Core>, h: &Hour, what: Told, now: i64) {
    let notes: Vec<(String, String, &'static str, Option<homesm_rules::NotifyAction>)> = {
        let m = lock(&core.model);
        let tz = m.tz_of(&h.home);
        let window = (h.start, h.end());
        m.people
            .keys()
            .filter(|x| crate::presence::lives_here(&m, &h.home, x))
            .filter_map(|person| {
                let lang = m.locale_of(person);
                let text = match what {
                    Told::Set => words::set(&lang, tz, window, h.baseline.wh()),
                    Told::Off => words::off(&lang, tz, window),
                    Told::Soon => words::soon(&lang, tz, window, h.baseline.wh()),
                    Told::Result => words::result(&lang, h.result.as_ref()?, h.baseline.wh()),
                };
                let show = (!crate::calendars::kids::is_child(&m, &h.home, person)).then(|| {
                    homesm_rules::NotifyAction {
                        id: "show".into(),
                        label: digest_words::words(&lang).show.into(),
                        link: Some("/energy".into()),
                    }
                });
                Some((person.clone(), text, words::words(&lang).title, show))
            })
            .collect()
    };
    let importance = if crate::quiet::silences(core, &h.home, now) {
        "low"
    } else {
        "normal"
    };
    let cause = Cause::new(CauseBy::System, CAUSE_ID);
    for (person, text, title, show) in notes {
        crate::automation::notify_one(
            core,
            &h.home,
            &person,
            Some(title),
            &text,
            importance,
            show.as_slice(),
            &cause,
            now,
        );
    }
}

// ------------------------------------------------------------------ the timer

/// When the timer is next needed at `now`: none while it runs or while the
/// clock was never set; else the earliest moment any hour needs it.
fn next_at(m: &Model, now: i64) -> Option<i64> {
    let t = &m.power_down;
    if t.running {
        return None;
    }
    if let Some(r) = t.retry {
        return Some(r);
    }
    if now < CLOCK_FLOOR_MS {
        return None;
    }
    // A home with energy off has none due until it is on again
    // (energy/switch.rs).
    t.homes
        .iter()
        .filter(|(h, _)| m.energy.on(h))
        .flat_map(|(_, x)| x)
        .map(Hour::due)
        .min()
}

/// The next of the timer's moments; none in safe mode or a demo.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() || core.is_demo() {
        return None;
    }
    next_at(&lock(&core.model), now_ms())
}

/// On every wake of the deadlines' task: when something is due, it is done
/// in a task of its own, and the timer set again after it.
pub fn due(core: &Arc<Core>) {
    if core.is_safe_mode() || core.is_demo() {
        return;
    }
    let now = now_ms();
    {
        let mut m = lock(&core.model);
        if next_at(&m, now).is_none_or(|x| x > now) {
            return;
        }
        m.power_down.running = true;
        m.power_down.retry = None;
    }
    let core = core.clone();
    tokio::spawn(async move {
        let r = run_due(&core, now).await;
        {
            let mut m = lock(&core.model);
            m.power_down.running = false;
            m.power_down.retry = r.as_ref().err().map(|_| now_ms() + RETRY_MS);
        }
        if let Err(e) = r {
            tracing::warn!("power-down hour: tried again in a minute: {e}");
        }
        core.wake.notify_one();
    });
}

/// Does what is due at `now`: an hour past its keeping goes; one within
/// [`REMIND`] of its start has its baseline fixed (and everyone told while
/// it has not started); one [`SETTLE`] past its end its result, told unless
/// it is more than a day late.
pub(crate) async fn run_due(core: &Arc<Core>, now: i64) -> Result<(), String> {
    let due: Vec<(String, String)> = {
        let m = lock(&core.model);
        m.power_down
            .homes
            .iter()
            .filter(|(h, _)| m.energy.on(h))
            .flat_map(|(_, x)| x)
            .filter(|h| h.due() <= now)
            .map(|h| (h.home.clone(), h.id.clone()))
            .collect()
    };
    for (home, id) in due {
        let current = |core: &Core| {
            lock(&core.model)
                .power_down
                .of(&home)
                .iter()
                .find(|h| h.id == id)
                .cloned()
        };
        let Some(h) = current(core) else { continue };
        if h.end() + KEEP <= now {
            delete(core, &id).await?;
            lock(&core.model).power_down.take(&home, &id);
            continue;
        }
        if !h.fixed {
            let b = baseline(core, &home, (h.start, h.minutes), now, Some(&id))
                .await
                .map_err(|e| e.message)?;
            let base = if b.known() { b } else { h.baseline };
            let remind = now < h.start;
            store(
                core,
                &id,
                vec![
                    ("baseline", json!(base)),
                    ("fixed", json!(true)),
                    ("reminded", json!(remind)),
                ],
            )
            .await?;
            let fixed = {
                let mut m = lock(&core.model);
                m.power_down.get_mut(&home, &id).map(|x| {
                    x.baseline = base;
                    x.fixed = true;
                    x.reminded = remind;
                    x.clone()
                })
            };
            if let Some(x) = fixed.filter(|_| remind) {
                tell_all(core, &x, Told::Soon, now);
            }
        }
        let Some(h) = current(core) else { continue };
        if !h.closed && h.end() + SETTLE <= now {
            let r = outcome(core, &h, now).await.map_err(|e| e.message)?;
            store(
                core,
                &id,
                vec![
                    ("closed", json!(true)),
                    ("result", r.clone().unwrap_or(Json::Null)),
                ],
            )
            .await?;
            let closed = {
                let mut m = lock(&core.model);
                m.power_down.get_mut(&home, &id).map(|x| {
                    x.closed = true;
                    x.result = r.clone();
                    x.clone()
                })
            };
            if let Some(x) = closed.filter(|x| x.result.is_some() && now - x.end() <= TOLD_LATE) {
                tell_all(core, &x, Told::Result, now);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn next_at_for(core: &Core, now: i64) -> Option<i64> {
    next_at(&lock(&core.model), now)
}

/// An hour put in as it would be kept, for the tests: in `home.db` and on
/// the model.
#[cfg(test)]
pub(crate) async fn put_for(core: &Arc<Core>, h: Hour) {
    insert(core, &h).await.unwrap();
    lock(&core.model).power_down.put(h);
}

/// The hours of a home as kept on the model, for the tests.
#[cfg(test)]
pub(crate) fn hours_of(core: &Core, home: &str) -> Vec<Hour> {
    lock(&core.model).power_down.of(home).to_vec()
}

/// A new hour of `home` from `start`, as `POST` makes it, for the tests.
#[cfg(test)]
pub(crate) fn new_hour(home: &str, by: &str, (start, minutes): (i64, i64), baseline: Baseline) -> Hour {
    Hour {
        format: FORMAT,
        id: homesm_base::ids::new("pd_"),
        home: home.to_owned(),
        start,
        minutes,
        by: by.to_owned(),
        set_at: start - HOUR,
        baseline,
        fixed: false,
        reminded: false,
        joined: Vec::new(),
        closed: false,
        result: None,
        stars: None,
    }
}

/// Every hour as `home.db` keeps it, read as at a start: by home, then the
/// oldest first.
#[cfg(test)]
pub(crate) async fn load_for(core: &Core) -> Vec<Hour> {
    let h = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    h.homes.into_values().flatten().collect()
}
