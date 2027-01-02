//! Replay of a rule against recorded history (docs/contracts/rules.md,
//! "Replay"; the API's `/automation/replay`).
//!
//! An engine of its own ([`Engine::for_replay`]) gets the rule, the home's
//! routines and scenes, and the home's structure as it is now. It is fed
//! from the history files in the order things happened: readings of each
//! value it follows or reads, merged by time, and the activity log's
//! events, arrivals and departures, module failures and devices'
//! availability; between them it is woken at the moments it asks for. It
//! sends nothing. The work runs on the blocking pool, reads the files
//! through read-only connections a chunk at a time, and is bounded in
//! values, inputs, runs and time.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, VecDeque};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_rules::{self as rules, DocKind, Engine, Home, Limits, Trace};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body};
use crate::core::{Core, lock};
use crate::db::{HOUR_BUCKET, SAMPLE_BUCKET, open_read, open_week_read};
use crate::model::{Right, ValueNames};

/// The longest period one replay covers.
pub const MAX_PERIOD_MS: i64 = 31 * DAY;
/// Runs recorded by one replay; later ones are counted.
pub const MAX_RUNS: usize = 100;
/// Inputs one replay reads: changes, events, arrivals and departures.
pub const MAX_INPUTS: u64 = 200_000;
/// The work one replay may take; in a demo [`crate::demo::REPLAY_MS`].
pub const MAX_WORK_MS: u128 = 10_000;
/// Values one replay follows.
pub const MAX_VALUES: usize = 200;
/// Readings of one value read from the files at once.
const CHUNK: usize = 256;
/// Activity entries read at once.
const ACTIVITY_CHUNK: usize = 512;
/// History files looked through for the reading before a moment.
const FILES_BACK: usize = 60;

/// The homes with a replay in progress: one at a time in a home.
static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

struct Busy(PathBuf);

impl Busy {
    fn take(dir: &FsPath) -> Option<Busy> {
        let mut b = lock(&BUSY);
        if b.iter().any(|d| d == dir) {
            return None;
        }
        b.push(dir.to_owned());
        Some(Busy(dir.to_owned()))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        lock(&BUSY).retain(|d| d != &self.0);
    }
}

// ------------------------------------------------------------------ reading history

/// How history keeps a value.
#[derive(Debug, Clone)]
pub(crate) enum Kept {
    Number,
    Bool,
    /// A state, by its position in this list.
    Options(Vec<String>),
    /// Texts, instants, times of day: not kept.
    Not,
}

/// The weeks' files that exist, oldest first, with the start of each week.
pub(crate) fn week_files(dir: &FsPath) -> Vec<(i64, PathBuf)> {
    let mut out: Vec<(i64, PathBuf)> = std::fs::read_dir(dir.join("history"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let week = name.strip_suffix(".db")?;
            Some((week_start(week)?, e.path()))
        })
        .collect();
    out.sort();
    out
}

/// The start of an ISO week named `2026-W45`, ms since 1970 UTC.
fn week_start(name: &str) -> Option<i64> {
    let (y, w) = name.split_once("-W")?;
    let y: i64 = y.parse().ok()?;
    let w: i64 = w.parse().ok()?;
    let jan4 = homesm_base::time::days_from_civil(y, 1, 4);
    let wd = (homesm_base::time::weekday(jan4) + 6) % 7;
    Some((jan4 - wd as i64 + (w - 1) * 7) * DAY)
}

/// Files whose week overlaps `from..=to`.
fn files_for(files: &[(i64, PathBuf)], from: i64, to: i64) -> Vec<PathBuf> {
    files
        .iter()
        .filter(|(start, _)| *start <= to && start + 7 * DAY > from)
        .map(|(_, p)| p.clone())
        .collect()
}

/// Readings of a value after `after` up to `to`, oldest first, at most
/// `limit`: numbers from `sample`, states from `state_change`.
pub(crate) fn read_after(
    files: &[(i64, PathBuf)],
    vid: i64,
    kept: &Kept,
    after: i64,
    to: i64,
    limit: usize,
) -> Vec<(i64, Option<f64>)> {
    let (table, col) = match kept {
        Kept::Number => ("sample", "v"),
        Kept::Bool | Kept::Options(_) => ("state_change", "state"),
        Kept::Not => return Vec::new(),
    };
    // One seek per bucket of each file's week, in the key's order.
    let sql = crate::history::range_sql(table, col);
    let first = after.saturating_add(1);
    let mut out = Vec::new();
    for path in files_for(files, after, to) {
        let Some((lo, hi)) = crate::db::week_buckets(&path, first, to, SAMPLE_BUCKET) else {
            continue;
        };
        let Ok(Some(c)) = open_week_read(&path) else {
            continue;
        };
        let Ok(mut st) = c.prepare(&sql) else { continue };
        let Ok(rows) = st.query_map(params![lo, hi, vid, first, to, (limit - out.len()) as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
        }) else {
            continue;
        };
        out.extend(rows.flatten());
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// The last reading of a value at or before `at`, found from its last
/// report time as the model holds it (`known`, [`crate::history::walk_from`]).
pub(crate) fn read_at(
    files: &[(i64, PathBuf)],
    vid: i64,
    kept: &Kept,
    at: i64,
    known: Option<i64>,
) -> Option<(i64, Option<f64>)> {
    let (table, col) = match kept {
        Kept::Number => ("sample", "v"),
        Kept::Bool | Kept::Options(_) => ("state_change", "state"),
        Kept::Not => return None,
    };
    // Each file's buckets walked down from where the value's newest row can
    // be, stopping at the first row; a file that starts after it is skipped.
    let sql = crate::history::before_sql(table, col);
    let from = crate::history::walk_from(at, known);
    for (_, path) in files.iter().rev().filter(|(s, _)| *s <= at).take(FILES_BACK) {
        let Some((lo, hi)) = crate::db::week_buckets(path, i64::MIN, from, SAMPLE_BUCKET) else {
            continue;
        };
        let Ok(Some(c)) = open_week_read(path) else {
            continue;
        };
        if let Ok(x) = c.query_row(&sql, params![lo, hi, vid, at], |r| Ok((r.get(0)?, r.get(1)?))) {
            return Some(x);
        }
    }
    None
}

/// A value's hourly means that start from `?4` to before `?5`, in the days
/// `?1` to `?2` that `stats.db` holds, oldest first: one seek per day.
pub(crate) fn hourly_sql() -> String {
    format!(
        "SELECT start, mean FROM stat_hour WHERE d IN {} AND value_id = ?3 AND start >= ?4 AND start < ?5
           AND mean IS NOT NULL ORDER BY d, start LIMIT 1000",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// Hourly means of a value from `from` up to `until`, from `stats.db`.
pub(crate) fn read_hourly(dir: &FsPath, vid: i64, from: i64, until: i64) -> Vec<(i64, Option<f64>)> {
    let start = from - from.rem_euclid(HOUR);
    if start >= until {
        return Vec::new();
    }
    let Ok(c) = open_read(&dir.join("stats.db")) else {
        return Vec::new();
    };
    let Ok(mut st) = c.prepare(&hourly_sql()) else {
        return Vec::new();
    };
    let days = (start / HOUR_BUCKET, until / HOUR_BUCKET);
    st.query_map(params![days.0, days.1, vid, start, until], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

#[derive(Debug, Clone)]
struct ActivityIn {
    id: i64,
    t: i64,
    what: String,
    device: Option<String>,
    part: Option<String>,
    capability: Option<String>,
    value: Option<String>,
    data: Option<String>,
    outcome: Option<String>,
    cause_id: Option<String>,
}

const ACTIVITY: &str =
    "SELECT id, t, what, device, part, capability, value, data, outcome, cause_id FROM activity
    WHERE what IN ('event', 'person', 'presence', 'module', 'availability')";

fn activity_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityIn> {
    Ok(ActivityIn {
        id: r.get(0)?,
        t: r.get(1)?,
        what: r.get(2)?,
        device: r.get(3)?,
        part: r.get(4)?,
        capability: r.get(5)?,
        value: r.get(6)?,
        data: r.get(7)?,
        outcome: r.get(8)?,
        cause_id: r.get(9)?,
    })
}

/// The activity entries the engine is told of from `from` to `to` that
/// are not written yet, those being written included.
fn held_activity(core: &Core, from: i64, to: i64) -> Vec<ActivityIn> {
    lock(&core.history)
        .unwritten_activity()
        .filter(|a| a.t >= from && a.t <= to)
        .filter(|a| ["event", "person", "presence", "module", "availability"].contains(&a.what.as_str()))
        .map(|a| ActivityIn {
            id: a.id,
            t: a.t,
            what: a.what.clone(),
            device: a.device.clone(),
            part: a.part.clone(),
            capability: a.capability.clone(),
            value: a.value.clone(),
            data: a.data.clone(),
            outcome: a.outcome.clone(),
            cause_id: a.cause_id.clone(),
        })
        .collect()
}

/// Activity entries the engine is told of, with ids after `after_id`.
fn read_activity(files: &[(i64, PathBuf)], after_id: i64, from: i64, to: i64) -> Vec<ActivityIn> {
    let mut out = Vec::new();
    for path in files_for(files, from, to) {
        let Ok(Some(c)) = open_week_read(&path) else {
            continue;
        };
        let Ok(mut st) = c.prepare(&format!(
            "{ACTIVITY} AND id > ?1 AND t >= ?2 AND t <= ?3 ORDER BY id LIMIT ?4"
        )) else {
            continue;
        };
        let Ok(rows) = st.query_map(
            params![after_id, from, to, (ACTIVITY_CHUNK - out.len()) as i64],
            activity_row,
        ) else {
            continue;
        };
        out.extend(rows.flatten());
        if out.len() >= ACTIVITY_CHUNK {
            break;
        }
    }
    out
}

/// A person's presence as replay keeps it: at home, asleep.
type Was = (bool, bool);

/// The person and what an entry `person` says: at home, asleep; older
/// entries name the person only as their cause.
fn person_entry(cause_id: Option<&str>, data: &Json) -> Option<(String, Option<bool>, Option<bool>, bool)> {
    let named = data.get("person").and_then(Json::as_str);
    let who = named.or(cause_id)?.to_owned();
    let home = data.get("home").and_then(Json::as_bool);
    let asleep = data.get("asleep").and_then(Json::as_bool);
    (home.is_some() || asleep.is_some()).then_some((who, home, asleep, named.is_none()))
}

fn occupancy_of(s: &str) -> Option<rules::Occupancy> {
    Some(match s {
        "someone_home" => rules::Occupancy::SomeoneHome,
        "everyone_asleep" => rules::Occupancy::EveryoneAsleep,
        "nobody_home" => rules::Occupancy::NobodyHome,
        _ => return None,
    })
}

/// What presence was at a moment: who was home, and the household's
/// occupancy and the home's mode, when recorded.
type PresenceAt = (
    HashMap<String, Was>,
    Option<rules::Occupancy>,
    Option<rules::HomeMode>,
);

/// Who was at home at `at`, from the last change of each, and the
/// household's occupancy and the home's mode, when recorded.
fn presence_at(files: &[(i64, PathBuf)], at: i64) -> PresenceAt {
    let mut out = HashMap::new();
    let mut occupancy = None;
    let mut mode = None;
    for (_, path) in files.iter().rev().filter(|(s, _)| *s <= at).take(FILES_BACK) {
        let Ok(Some(c)) = open_week_read(path) else {
            continue;
        };
        let Ok(mut st) = c.prepare(
            "SELECT what, cause_id, data FROM activity WHERE what IN ('person', 'presence') AND t <= ?1 AND data IS NOT NULL ORDER BY id DESC LIMIT 1000",
        ) else {
            continue;
        };
        let Ok(rows) = st.query_map([at], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) else {
            continue;
        };
        for (what, who, data) in rows.flatten() {
            let Ok(d) = serde_json::from_str::<Json>(&data) else {
                continue;
            };
            if what == "presence" {
                if occupancy.is_none() {
                    occupancy = d.get("occupancy").and_then(Json::as_str).and_then(occupancy_of);
                }
                if mode.is_none() {
                    mode = d
                        .get("home_mode")
                        .and_then(Json::as_str)
                        .and_then(rules::HomeMode::parse);
                }
                continue;
            }
            if let Some((w, home, asleep, _)) = person_entry(who.as_deref(), &d) {
                let was = match (home, asleep) {
                    (Some(h), _) => (h, false),
                    (_, Some(a)) => (true, a),
                    _ => continue,
                };
                out.entry(w).or_insert(was);
            }
        }
    }
    (out, occupancy, mode)
}

// ------------------------------------------------------------------ the home as it was

/// One value as history has it, read a chunk at a time.
struct Series {
    key: ValueNames,
    vid: Option<i64>,
    kept: Kept,
    /// Readings not yet given to the engine, oldest first.
    next: VecDeque<(i64, Option<f64>)>,
    /// Read from the files up to this moment.
    read_to: i64,
    /// The files hold no more readings in the period.
    done: bool,
    current: Option<rules::Current>,
    /// Ever had a reading in the replay.
    seen: bool,
}

impl Series {
    fn data(&self, x: Option<f64>) -> Option<Data> {
        let x = x?;
        match &self.kept {
            Kept::Number => Some(Data::Number(x)),
            Kept::Bool => Some(Data::Bool(x != 0.0)),
            Kept::Options(o) => usize::try_from(x as i64)
                .ok()
                .and_then(|i| o.get(i))
                .map(|s| Data::Text(s.clone())),
            Kept::Not => None,
        }
    }
}

struct Replaying {
    core: Arc<Core>,
    /// The home whose rule is replayed: its devices, places and history.
    home: String,
    dir: PathBuf,
    files: Vec<(i64, PathBuf)>,
    /// Where readings begin.
    kept_from: Option<i64>,
    from: i64,
    to: i64,
    now: Cell<i64>,
    series: RefCell<Vec<Series>>,
    by_key: RefCell<HashMap<ValueNames, usize>>,
    /// Series with readings to give, by the time of their next one.
    queue: RefCell<BinaryHeap<Reverse<(i64, usize)>>>,
    presence: RefCell<HashMap<String, Was>>,
    /// The household's occupancy as the activity log recorded it.
    occupancy: Cell<Option<rules::Occupancy>>,
    /// The home's mode as the activity log recorded it.
    mode: Cell<Option<rules::HomeMode>>,
    /// The last change of a person, for the household's change after it.
    last_change: RefCell<Option<(String, rules::PresenceChange)>>,
    statistics_only: RefCell<BTreeMap<ValueNames, i64>>,
    too_many: Cell<bool>,
}

impl Replaying {
    fn kept_of(&self, key: &ValueNames) -> Kept {
        let cat = Catalogue::get();
        let Some(def) = cat.capability(&key.2).and_then(|c| c.value(&key.3)) else {
            return Kept::Not;
        };
        match def.kind {
            ValueType::Integer | ValueType::Number => Kept::Number,
            ValueType::Boolean => Kept::Bool,
            ValueType::Enum => {
                let own = lock(&self.core.model)
                    .devices
                    .get(&key.0)
                    .and_then(|d| d.part_capability(&key.1, &key.2))
                    .and_then(|pc| pc.limits.get(&key.3))
                    .and_then(|l| l.options.clone());
                Kept::Options(own.unwrap_or_else(|| def.options.clone()))
            }
            _ => Kept::Not,
        }
    }

    /// The series of a value, read as it was at the replay's moment.
    fn series_of(&self, key: &ValueNames) -> Option<usize> {
        if let Some(i) = self.by_key.borrow().get(key) {
            return Some(*i);
        }
        if self.series.borrow().len() >= MAX_VALUES {
            self.too_many.set(true);
            return None;
        }
        let at = self.now.get();
        let kept = self.kept_of(key);
        let (vid, known) = {
            let m = lock(&self.core.model);
            (
                m.value_ids.get(key).copied(),
                crate::history::known_report(&m, key, !matches!(kept, Kept::Number)),
            )
        };
        let mut s = Series {
            key: key.clone(),
            vid,
            kept,
            next: VecDeque::new(),
            read_to: at,
            done: false,
            current: None,
            seen: false,
        };
        if let Some(vid) = vid {
            // Before readings begin, hourly means stand in for a number.
            if let (Kept::Number, Some(kf)) = (&s.kept, self.kept_from)
                && at < kf
            {
                let hours = read_hourly(&self.dir, vid, self.from, kf.min(self.to));
                if !hours.is_empty() {
                    self.statistics_only
                        .borrow_mut()
                        .insert(key.clone(), kf.min(self.to));
                    let (before, after): (Vec<_>, Vec<_>) = hours.into_iter().partition(|h| h.0 <= at);
                    if let Some(&(t, v)) = before.last() {
                        s.current = s.data(v).map(|d| current(d, t));
                        s.seen = true;
                    }
                    s.next.extend(after);
                    s.read_to = kf.min(self.to);
                }
            } else if let Some((t, v)) = read_at(&self.files, vid, &s.kept, at, known) {
                s.current = s.data(v).map(|d| current(d, t));
                s.seen = s.current.is_some();
            }
        }
        let i = {
            let mut list = self.series.borrow_mut();
            list.push(s);
            list.len() - 1
        };
        self.by_key.borrow_mut().insert(key.clone(), i);
        self.refill(i);
        Some(i)
    }

    /// Reads the next readings of a series when it has none waiting, and
    /// queues it by the time of its next one.
    fn refill(&self, i: usize) {
        let mut list = self.series.borrow_mut();
        let Some(s) = list.get_mut(i) else { return };
        if s.next.is_empty() && !s.done {
            match s.vid {
                Some(vid) => {
                    // The tail not yet written to the files, taken before
                    // they are read: a batch being written stays in memory
                    // until it is in them, and what they hold by then is
                    // not taken twice.
                    let held: Vec<(i64, Option<f64>)> = {
                        let h = lock(&self.core.history);
                        let first = s.read_to.saturating_add(1);
                        match s.kept {
                            Kept::Number => h.unwritten_numbers(vid, first, self.to),
                            Kept::Bool | Kept::Options(_) => h
                                .unwritten_states(vid, first, self.to)
                                .into_iter()
                                .map(|(t, x)| (t, Some(x as f64)))
                                .collect(),
                            Kept::Not => Vec::new(),
                        }
                    };
                    let got = read_after(&self.files, vid, &s.kept, s.read_to, self.to, CHUNK);
                    if got.len() < CHUNK {
                        s.done = true;
                        let after = got.last().map_or(s.read_to, |g| g.0);
                        s.next.extend(got);
                        s.next.extend(held.into_iter().filter(|x| x.0 > after));
                    } else {
                        s.read_to = got.last().map_or(s.read_to, |g| g.0);
                        s.next.extend(got);
                    }
                }
                None => s.done = true,
            }
        }
        if let Some(&(t, _)) = s.next.front() {
            self.queue.borrow_mut().push(Reverse((t, i)));
        }
    }
}

fn pop(q: &RefCell<BinaryHeap<Reverse<(i64, usize)>>>) -> Option<usize> {
    q.borrow_mut().pop().map(|Reverse((_, i))| i)
}

fn current(data: Data, t: i64) -> rules::Current {
    rules::Current {
        data,
        quality: Quality::Fresh,
        at: t,
        since: t,
    }
}

impl Home for Replaying {
    fn device(&self, id: &str) -> Option<rules::DeviceInfo> {
        crate::automation::with_home(&self.core, &self.home, |h| h.device(id))
    }
    fn device_ids(&self) -> Vec<String> {
        crate::automation::with_home(&self.core, &self.home, |h| h.device_ids())
    }
    fn place(&self, id: &str) -> Option<rules::PlaceInfo> {
        crate::automation::with_home(&self.core, &self.home, |h| h.place(id))
    }
    fn place_contains(&self, outer: &str, inner: &str) -> bool {
        crate::automation::with_home(&self.core, &self.home, |h| h.place_contains(outer, inner))
    }
    fn value(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<rules::Current> {
        let key: ValueNames = (device.into(), part.into(), capability.into(), value.into());
        let i = self.series_of(&key)?;
        self.series.borrow().get(i)?.current.clone()
    }
    fn history(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        stat: rules::Stat,
        from: i64,
        to: i64,
    ) -> Option<f64> {
        let to = to.min(self.now.get());
        crate::automation::with_home(&self.core, &self.home, |h| {
            h.history(device, part, capability, value, stat, from, to)
        })
    }
    fn person(&self, id: &str) -> Option<rules::PersonInfo> {
        let mut p = crate::automation::with_home(&self.core, &self.home, |h| h.person(id))?;
        let was = self.presence.borrow().get(id).copied();
        p.home = was.map(|w| w.0);
        p.asleep = was.is_some_and(|w| w.1);
        // Zones entered and left are never recorded, so a replay knows none.
        p.zone = None;
        Some(p)
    }
    fn zone(&self, id: &str) -> Option<String> {
        crate::automation::with_home(&self.core, &self.home, |h| h.zone(id))
    }
    fn household(&self) -> rules::Household {
        let mut h = rules::household_of(self);
        if let Some(o) = self.occupancy.get() {
            h.occupancy = o;
        }
        h.home_mode = self.mode.get().unwrap_or_else(|| h.own_mode());
        h
    }
    fn person_ids(&self) -> Vec<String> {
        crate::automation::with_home(&self.core, &self.home, |h| h.person_ids())
    }
    fn time_zone(&self) -> homesm_base::tz::TimeZone {
        crate::automation::with_home(&self.core, &self.home, |h| h.time_zone())
    }
    fn location(&self) -> Option<(f64, f64)> {
        crate::automation::with_home(&self.core, &self.home, |h| h.location())
    }
    /// The quiet hours the home has now, at the times replayed.
    fn quiet_hours(&self) -> Option<homesm_rules::QuietHours> {
        crate::automation::with_home(&self.core, &self.home, |h| h.quiet_hours())
    }
}

// ------------------------------------------------------------------ the replay

/// What history never holds that this rule uses.
fn cannot_tell(doc: &Json) -> Vec<&'static str> {
    let text = doc.to_string();
    let mut out = Vec::new();
    if text.contains(r#""kind":"webhook""#) {
        out.push("webhooks");
    }
    if text.contains(r#""do":"notify""#)
        && (text.contains(r#""wait":true"#) || text.contains(r#""answer_into""#))
    {
        out.push("answers");
    }
    if ["command", "apply_scene", "restore", "run_routine"]
        .iter()
        .any(|d| text.contains(&format!(r#""do":"{d}""#)))
    {
        out.push("effects");
    }
    out
}

fn value_ref(k: &ValueNames) -> Json {
    json!({ "device": k.0, "part": k.1, "capability": k.2, "value": k.3 })
}

#[derive(Default)]
struct Read {
    changes: u64,
    events: u64,
    people: u64,
    system: u64,
}

/// The work one replay may take on this core.
pub(crate) fn work_ms(core: &Core) -> u128 {
    if core.is_demo() {
        crate::demo::REPLAY_MS
    } else {
        MAX_WORK_MS
    }
}

/// Replays a rule document of `home` over `from..=to`. Answers the API's
/// `Replay`, or the rule's problems.
pub fn run(core: Arc<Core>, home: &str, doc: Json, from: i64, to: i64) -> Result<Json, Vec<rules::Problem>> {
    let started = Instant::now();
    let dir = core.cfg.data_dir.clone();
    let files = week_files(&dir);
    let kept_from = files.first().map(|f| f.0);
    let r = Replaying {
        core: core.clone(),
        home: home.to_owned(),
        dir: dir.clone(),
        files,
        kept_from,
        from,
        to,
        now: Cell::new(from),
        series: RefCell::new(Vec::new()),
        by_key: RefCell::new(HashMap::new()),
        queue: RefCell::new(BinaryHeap::new()),
        presence: RefCell::new(HashMap::new()),
        occupancy: Cell::new(None),
        mode: Cell::new(None),
        last_change: RefCell::new(None),
        statistics_only: RefCell::new(BTreeMap::new()),
        too_many: Cell::new(false),
    };
    let (was, occupancy, mode) = presence_at(&r.files, from);
    *r.presence.borrow_mut() = was;
    r.occupancy.set(occupancy);
    r.mode.set(mode);
    let limits = Limits {
        traces: MAX_RUNS,
        ..Limits::default()
    };
    let mut engine = Engine::for_replay(limits);
    // The home's routines and scenes, as they are now.
    for kind in ["routines", "scenes"] {
        for e in crate::automation::list(&core, home, kind) {
            engine.load(e["document"].clone(), &r, from);
        }
    }
    engine.recheck_all(&r, from);
    let mut doc = doc;
    doc["enabled"] = json!(true);
    let tell = cannot_tell(&doc);
    let parsed = engine.put(doc, &r, from)?;
    let id = parsed.id().to_owned();
    let mut runs: Vec<Trace> = Vec::new();
    let mut more = 0usize;
    let mut read = Read::default();
    let mut followed = 0usize;
    let mut activity: VecDeque<ActivityIn> = VecDeque::new();
    let mut activity_after = 0i64;
    let mut activity_done = false;
    let mut pending_read = false;
    let mut held: Vec<ActivityIn> = Vec::new();
    let mut stopped_by: Option<&str> = None;
    let mut until = to;
    let mut inputs = 0u64;
    let collect = |engine: &mut Engine, runs: &mut Vec<Trace>, more: &mut usize| {
        let _ = engine.take_outputs();
        for mut t in engine.take_traces(DocKind::Rule, &id) {
            if runs.len() < MAX_RUNS {
                t.replay = true;
                runs.push(t);
            } else {
                *more += 1;
            }
        }
    };
    collect(&mut engine, &mut runs, &mut more);
    loop {
        // The values the engine follows now, read from history too.
        let w = engine.watched();
        if w.values.len() + w.capabilities.len() != followed {
            followed = w.values.len() + w.capabilities.len();
            let mut keys: Vec<ValueNames> = w.values.clone();
            if !w.capabilities.is_empty() {
                let m = lock(&core.model);
                for k in m.value_ids.keys() {
                    if w.capabilities.iter().any(|(c, v)| *c == k.2 && *v == k.3) {
                        keys.push((**k).clone());
                    }
                }
            }
            for k in keys {
                r.series_of(&k);
            }
        }
        if inputs >= MAX_INPUTS {
            stopped_by = Some("inputs");
        } else if started.elapsed().as_millis() >= work_ms(&core) {
            stopped_by = Some("time");
        }
        if stopped_by.is_some() {
            until = r.now.get();
            break;
        }
        if activity.is_empty() && !activity_done {
            // The entries not yet written are taken before the files are
            // read: a batch being written stays in memory until it is in
            // them.
            let taken = held_activity(&core, from, to);
            let got = read_activity(&r.files, activity_after, from, to);
            if got.len() < ACTIVITY_CHUNK {
                activity_done = true;
                held = taken;
            }
            activity_after = got.last().map_or(activity_after, |a| a.id);
            activity.extend(got);
        }
        if activity.is_empty() && activity_done && !pending_read {
            pending_read = true;
            // The entries not yet written to the files, without those the
            // files held by the time they were read.
            let mut p: Vec<ActivityIn> = std::mem::take(&mut held)
                .into_iter()
                .filter(|a| a.id > activity_after)
                .collect();
            p.sort_by_key(|a| a.id);
            activity.extend(p);
        }
        // The earliest of: a moment the engine asked for, an activity entry,
        // a reading; in that order when they fall together.
        let next_value = r.queue.borrow().peek().map(|Reverse((t, _))| *t);
        let next_activity = activity.front().map(|a| a.t);
        let mut pick: Option<(i64, u8)> = None;
        for (t, which) in [(engine.next_wake(), 0u8), (next_activity, 1), (next_value, 2)] {
            if let Some(t) = t
                && pick.is_none_or(|(b, _)| t < b)
            {
                pick = Some((t, which));
            }
        }
        let Some((at, which)) = pick.filter(|(t, _)| *t <= to) else {
            break;
        };
        let at = at.max(r.now.get());
        r.now.set(at);
        if which == 0 {
            engine.tick(&r, at);
        } else if which == 1 {
            inputs += 1;
            if let Some(a) = activity.pop_front() {
                feed_activity(&mut engine, &r, at, &a, &mut read);
            }
        } else if let Some(i) = pop(&r.queue) {
            inputs += 1;
            let change = {
                let mut list = r.series.borrow_mut();
                list.get_mut(i).and_then(|s| {
                    let (t, x) = s.next.pop_front()?;
                    let data = s.data(x);
                    let old = s.current.as_ref().map(|c| c.data.clone());
                    let changed = old != data;
                    match &data {
                        Some(d) => {
                            let since = if changed {
                                t
                            } else {
                                s.current.as_ref().map_or(t, |c| c.since)
                            };
                            s.current = Some(rules::Current {
                                data: d.clone(),
                                quality: Quality::Fresh,
                                at: t,
                                since,
                            });
                            s.seen = true;
                        }
                        None => {
                            if let Some(c) = s.current.as_mut() {
                                c.quality = Quality::Unknown;
                                c.at = t;
                            }
                        }
                    }
                    Some((s.key.clone(), old, data, changed))
                })
            };
            r.refill(i);
            if let Some((k, old, Some(new), true)) = change {
                read.changes += 1;
                engine.on_value(&r, at, &k.0, &k.1, &k.2, &k.3, old.as_ref(), &new, None);
            }
        }
        collect(&mut engine, &mut runs, &mut more);
    }
    collect(&mut engine, &mut runs, &mut more);
    // Runs still going at the end of the period end there.
    for mut t in engine.traces(DocKind::Rule, &id) {
        if runs.len() < MAX_RUNS {
            t.replay = true;
            runs.push(t);
        } else {
            more += 1;
        }
    }
    let mut not_recorded: BTreeSet<ValueNames> = BTreeSet::new();
    for s in r.series.borrow().iter() {
        if matches!(s.kept, Kept::Not) || s.vid.is_none() || !s.seen {
            not_recorded.insert(s.key.clone());
        }
    }
    let statistics_only: Vec<Json> = r
        .statistics_only
        .borrow()
        .iter()
        .map(|(k, until)| {
            let mut v = value_ref(k);
            v["until"] = json!(format_rfc3339(*until));
            v
        })
        .collect();
    let mut out = json!({
        "from": format_rfc3339(from),
        "to": format_rfc3339(to),
        "until": format_rfc3339(until),
        "complete": stopped_by.is_none(),
        "runs": runs,
        "more_runs": more,
        "read": { "changes": read.changes, "events": read.events, "people": read.people, "system": read.system },
        "history": {
            "kept_from": kept_from.map(format_rfc3339),
            "not_recorded": not_recorded.iter().map(value_ref).collect::<Vec<_>>(),
            "statistics_only": statistics_only,
            "cannot_tell": tell,
        },
    });
    if let Some(s) = stopped_by {
        out["stopped_by"] = json!(s);
    }
    if r.too_many.get() {
        tracing::info!("a replay followed the most values it may, {MAX_VALUES}");
    }
    Ok(out)
}

fn feed_activity(engine: &mut Engine, r: &Replaying, at: i64, a: &ActivityIn, read: &mut Read) {
    match a.what.as_str() {
        "event" => {
            let (Some(d), Some(p), Some(c), Some(e)) = (&a.device, &a.part, &a.capability, &a.value) else {
                return;
            };
            let data: BTreeMap<String, Data> = a
                .data
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            read.events += 1;
            engine.on_event(r, at, d, p, c, e, &data);
        }
        "person" => {
            let Some(d) = a
                .data
                .as_deref()
                .and_then(|s| serde_json::from_str::<Json>(s).ok())
            else {
                return;
            };
            let Some((who, home, asleep, old)) = person_entry(a.cause_id.as_deref(), &d) else {
                return;
            };
            read.people += 1;
            let before = rules::Home::household(r).occupancy;
            let change = {
                let mut p = r.presence.borrow_mut();
                let was = p.get(&who).copied();
                let (change, now) = match (home, asleep) {
                    (Some(true), _) => (rules::PresenceChange::Arrives, (true, was.is_some_and(|w| w.1))),
                    (Some(false), _) => (rules::PresenceChange::Leaves, (false, false)),
                    (_, Some(true)) => (rules::PresenceChange::FallsAsleep, (true, true)),
                    _ => (rules::PresenceChange::WakesUp, (true, false)),
                };
                p.insert(who.clone(), now);
                change
            };
            *r.last_change.borrow_mut() = Some((who.clone(), change));
            engine.on_presence(
                r,
                at,
                &rules::PresenceInput::Person {
                    person: who.clone(),
                    change,
                    zone: None,
                    cause: None,
                },
            );
            // Entries from before the household was recorded: it is worked
            // out from the people at once.
            if old {
                r.occupancy.set(None);
                let after = rules::Home::household(r).occupancy;
                if after != before {
                    engine.on_presence(
                        r,
                        at,
                        &rules::PresenceInput::Household {
                            from: before,
                            to: after,
                            person: Some(who),
                            change,
                            cause: None,
                        },
                    );
                }
            }
        }
        "presence" => {
            let data = a
                .data
                .as_deref()
                .and_then(|s| serde_json::from_str::<Json>(s).ok());
            // The home's mode changed.
            if let Some(to) = data.as_ref().and_then(|d| {
                d.get("home_mode")
                    .and_then(Json::as_str)
                    .and_then(rules::HomeMode::parse)
            }) {
                let from = rules::Home::household(r).home_mode;
                r.mode.set(Some(to));
                if from != to {
                    read.people += 1;
                    engine.on_presence(
                        r,
                        at,
                        &rules::PresenceInput::HomeMode {
                            from,
                            to,
                            cause: None,
                        },
                    );
                }
                return;
            }
            let Some(to) = data
                .as_ref()
                .and_then(|d| d.get("occupancy").and_then(Json::as_str).and_then(occupancy_of))
            else {
                return;
            };
            let from = rules::Home::household(r).occupancy;
            r.occupancy.set(Some(to));
            if from == to {
                return;
            }
            let last = r.last_change.borrow().clone();
            let change = match (from, to) {
                (_, rules::Occupancy::NobodyHome) => rules::PresenceChange::Leaves,
                (rules::Occupancy::NobodyHome, _) => rules::PresenceChange::Arrives,
                _ => last.as_ref().map_or(rules::PresenceChange::WakesUp, |l| l.1),
            };
            read.people += 1;
            engine.on_presence(
                r,
                at,
                &rules::PresenceInput::Household {
                    from,
                    to,
                    person: last.map(|l| l.0),
                    change,
                    cause: None,
                },
            );
        }
        "module" => {
            let Some(m) = &a.value else { return };
            let ev = match a.outcome.as_deref() {
                Some("failed") => rules::SystemEvent::ModuleFailed(m.clone()),
                Some("confirmed") => rules::SystemEvent::ModuleRecovered(m.clone()),
                _ => return,
            };
            read.system += 1;
            engine.on_system(r, at, ev);
        }
        "availability" => {
            let Some(d) = &a.device else { return };
            let ev = match a.data.as_deref() {
                Some("\"online\"") => rules::SystemEvent::DeviceAvailable(d.clone()),
                Some("\"offline\"") => rules::SystemEvent::DeviceUnavailable(d.clone()),
                _ => return,
            };
            read.system += 1;
            engine.on_system(r, at, ev);
        }
        // Leaving the network or joining it again, with the availability it
        // brought, as the core fired them: the availability first.
        "network" => {
            let Some(d) = &a.device else { return };
            let reached = match a.value.as_deref() {
                Some("online") => Some(rules::SystemEvent::DeviceAvailable(d.clone())),
                Some("offline") => Some(rules::SystemEvent::DeviceUnavailable(d.clone())),
                _ => None,
            };
            let left =
                (a.data.as_deref() == Some("\"left\"")).then(|| rules::SystemEvent::DeviceLeft(d.clone()));
            for ev in reached.into_iter().chain(left) {
                read.system += 1;
                engine.on_system(r, at, ev);
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ the API

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayBody {
    rule: Option<String>,
    document: Option<Json>,
    from: String,
    to: Option<String>,
}

fn problems_json(p: &[rules::Problem]) -> Json {
    json!(
        p.iter()
            .map(|x| json!({ "at": x.at, "code": x.code.as_str(), "message": x.message }))
            .collect::<Vec<_>>()
    )
}

async fn replay(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Body(b): Body<ReplayBody>,
) -> Result<Response, ApiError> {
    if !p.is_admin() && p.rights.home < Right::Configure {
        return Err(ApiError::forbidden("you may not change automations"));
    }
    let now = now_ms();
    let from = parse_rfc3339(&b.from).ok_or_else(|| ApiError::invalid("/from", "an RFC 3339 instant"))?;
    let to = match &b.to {
        Some(t) => parse_rfc3339(t).ok_or_else(|| ApiError::invalid("/to", "an RFC 3339 instant"))?,
        None => now,
    };
    if to > now + MINUTE {
        return Err(ApiError::invalid("/to", "a replay ends now at the latest"));
    }
    if from >= to {
        return Err(ApiError::invalid("/from", "the period starts before it ends"));
    }
    if to - from > MAX_PERIOD_MS {
        return Err(ApiError::invalid("/from", "a replay covers at most 31 days"));
    }
    let doc = match (b.rule, b.document) {
        (Some(id), None) => crate::automation::entry_of(&core, &p.home, "rule", &id)
            .map(|e| e["document"].clone())
            .ok_or_else(|| ApiError::not_found("rule"))?,
        (None, Some(d)) => d,
        _ => {
            return Err(ApiError::invalid(
                "",
                "a saved rule or a document, one of the two",
            ));
        }
    };
    if doc.get("type").and_then(Json::as_str) != Some(DocKind::Rule.as_str()) {
        return Err(ApiError::problems(
            json!([{ "at": "/type", "code": "shape", "message": "a replay runs a rule" }]),
        ));
    }
    let busy = Busy::take(&core.cfg.data_dir).ok_or_else(|| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "another replay is running in this home",
        )
    })?;
    let (core2, home) = (core.clone(), p.home.clone());
    let out = tokio::task::spawn_blocking(move || {
        let _busy = busy;
        // History not yet written is in memory; the files have the rest.
        run(core2, &home, doc, from, to)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?;
    match out {
        Ok(v) => Ok(axum::Json(v).into_response()),
        Err(p) => Err(ApiError::problems(problems_json(&p))),
    }
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/automation/replay", post(replay))
}

#[cfg(test)]
mod tests;
