//! The morning's solar forecast of each home's day: `GET /energy` with
//! `include=forecast` (docs/contracts/api.md, "Energy", "The morning's
//! forecast"; architecture.md, "Inside `home.db`").
//!
//! Each day from [`FROM`] (06:00) in a home's time zone until [`UNTIL`]
//! (12:00), the core reads each `solar_forecast` device of the home once,
//! at the first look that finds its forecast for the day fresh ([`take`],
//! by this module's task, every [`LOOK_EVERY`] while a home is in its
//! morning): the power expected in each of its `hour_N` parts whose
//! `starts` falls in the day, times the hour, and its `today` part's
//! `energy`. Each home's day is one document ([`Day`]) in `home.db`'s
//! `energy_forecast (home, day)`, written when a device is read and never
//! changed after its morning; it is kept for ever. The running morning's
//! document is also held in memory ([`Forecasts`]), so a look reads nothing
//! from the disk. [`of`] gives a day's to the person asking.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::Quality;
use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::live::Role;
use super::{has, round};
use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model, Right};

/// The capability a forecast device has.
pub const CAPABILITY: &str = "solar_forecast";
/// The morning begins: 06:00, in seconds after local midnight.
pub const FROM: u32 = 6 * 3600;
/// The morning ends: 12:00.
pub const UNTIL: u32 = 12 * 3600;
/// How often a home in its morning is looked at.
pub const LOOK_EVERY: Duration = Duration::from_secs(60);
/// The forecast devices a day keeps at most (the online module keeps four
/// sets of panels).
pub const MAX_DEVICES: usize = 16;
/// A day's hours at most: 25 on the day the clocks go back.
pub const MAX_HOURS: usize = 25;
/// The format of a day's document.
const FORMAT: u32 = 1;

/// One device's forecast of a day, as it was read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Read {
    pub device: String,
    /// When it was read (ms since 1970).
    pub taken: i64,
    /// Each hour of the day it covered: the hour's start (ms since 1970,
    /// oldest first) and the energy expected in it, in Wh.
    pub hours: Vec<(i64, f64)>,
    /// The day's energy expected, in Wh: its `today` part's, else its
    /// hours'.
    pub wh: f64,
}

/// A home's day as `energy_forecast` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    pub format: u32,
    /// The devices read that morning, by id.
    pub devices: Vec<Read>,
}

impl Default for Day {
    fn default() -> Day {
        Day {
            format: FORMAT,
            devices: Vec::new(),
        }
    }
}

/// The running morning of each home: its local day and what was read of it.
#[derive(Default)]
pub struct Forecasts {
    homes: Mutex<HashMap<String, (i64, Day)>>,
    started: AtomicBool,
    /// Wakes the task: a device changed, a home's switch moved.
    wake: tokio::sync::Notify,
    /// A home whose database calls a test makes fail.
    #[cfg(test)]
    fail: Mutex<Option<String>>,
}

// ------------------------------------------------------------------ the store

/// A home's day as stored, if it has one.
pub(crate) fn read(conn: &Connection, home: &str, day: i64) -> Result<Option<Day>, String> {
    let doc: Option<String> = conn
        .query_row(
            "SELECT doc FROM energy_forecast WHERE home = ?1 AND day = ?2",
            params![home, day],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    // A document this program cannot read is a day with none.
    Ok(doc.and_then(|d| serde_json::from_str(&d).ok()))
}

/// Keeps a home's day, while the home is there: checked on the database
/// thread, where a home's removal deletes its days in one transaction, so a
/// look that began before the removal leaves no row behind.
fn write(conn: &Connection, home: &str, day: i64, doc: &Day) -> Result<(), String> {
    let text = serde_json::to_string(doc).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO energy_forecast (home, day, doc)
         SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM place WHERE id = ?1)",
        params![home, day, text],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A home removed (installation.rs, `remove_empty`): its days go with it.
pub(crate) fn forget_home(conn: &Connection, home: &str) -> Result<(), String> {
    conn.execute("DELETE FROM energy_forecast WHERE home = ?1", params![home])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ reading the devices

/// A device of the home's own that gives a solar forecast: not a helper, a
/// list or another home's shown here.
pub(crate) fn forecaster(d: &DeviceRec) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE
    ) && d.info.parts.iter().any(|p| has(d, &p.part, CAPABILITY))
}

impl Forecasts {
    /// Whether the task runs.
    #[cfg(test)]
    pub(crate) fn running(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }
}

/// Whether `home` has a forecast device.
pub(crate) fn has_forecaster(m: &Model, home: &str) -> bool {
    m.devices.values().any(|d| d.home == home && forecaster(d))
}

/// The homes the task reads mornings of: those with energy on and a
/// forecast device.
fn homes_read(m: &Model) -> Vec<String> {
    m.homes()
        .iter()
        .filter(|h| m.energy.on(&h.id) && has_forecaster(m, &h.id))
        .map(|h| h.id.clone())
        .collect()
}

/// Energy turned off in `home`: its morning held in memory goes.
pub(crate) fn forget(core: &Core, home: &str) {
    lock(&core.energy_forecast.homes).remove(home);
    core.energy_forecast.wake.notify_one();
}

/// A device changed: the task looks at which homes it reads.
pub(crate) fn wake(core: &Core) {
    core.energy_forecast.wake.notify_one();
}

/// The forecast devices of `home` now, by id.
fn forecasters<'a>(m: &'a Model, home: &str) -> Vec<&'a DeviceRec> {
    let mut out: Vec<&DeviceRec> = m
        .devices
        .values()
        .filter(|d| d.home == home && forecaster(d))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// What `d` forecasts for the local day from `start` to `end`, read at
/// `now`: its parts' fresh values only, an hour by its `starts` in the day
/// and its power, `today`'s energy when read since the day began. None
/// while it has nothing fresh for the day.
fn read_device(m: &Model, d: &DeviceRec, (start, end): (i64, i64), now: i64) -> Option<Read> {
    let fresh = |part: &str, value: &str| {
        m.values
            .get(&(
                d.id.clone(),
                part.to_owned(),
                CAPABILITY.to_owned(),
                value.to_owned(),
            ))
            .filter(|v| v.quality == Quality::Fresh)
    };
    let mut hours: BTreeMap<i64, f64> = BTreeMap::new();
    for p in d.info.parts.iter().filter(|p| has(d, &p.part, CAPABILITY)) {
        let starts = fresh(&p.part, "starts").and_then(|v| v.data.as_str().and_then(parse_rfc3339));
        let power = fresh(&p.part, "power").and_then(|v| v.data.as_f64());
        if let (Some(s), Some(w)) = (starts, power)
            && (start..end).contains(&s)
        {
            // The power expected in the hour (W), times the hour: Wh.
            hours.insert(s, w.max(0.0));
        }
    }
    let today = fresh("today", "energy")
        .filter(|v| v.at >= start)
        .and_then(|v| v.data.as_f64());
    if hours.is_empty() && today.is_none() {
        return None;
    }
    let hours: Vec<(i64, f64)> = hours
        .into_iter()
        .take(MAX_HOURS)
        .map(|(s, wh)| (s, round(wh, 1)))
        .collect();
    let wh = today.map_or_else(|| hours.iter().map(|(_, wh)| wh).sum(), |e| e.max(0.0));
    Some(Read {
        device: d.id.clone(),
        taken: now,
        hours,
        wh: round(wh, 1),
    })
}

/// A home's local day that holds `t`: its number, its midnight, its next
/// midnight, and its morning (06:00 to 12:00).
struct Local {
    day: i64,
    start: i64,
    end: i64,
    from: i64,
    until: i64,
}

impl Local {
    fn of_day(tz: &TimeZone, day: i64) -> Local {
        Local {
            day,
            start: tz.at_day_time(day, 0),
            end: tz.at_day_time(day + 1, 0),
            from: tz.at_day_time(day, FROM),
            until: tz.at_day_time(day, UNTIL),
        }
    }

    fn at(tz: &TimeZone, t: i64) -> Local {
        Local::of_day(tz, tz.local_day(t))
    }

    fn morning(&self, t: i64) -> bool {
        (self.from..self.until).contains(&t)
    }
}

/// Reads, at `now`, every forecast device not read yet of each home in its
/// morning, and keeps what it read. A home whose database call fails is
/// said in the log and looked at again at the next look; the others go on.
pub(crate) async fn take(core: &Arc<Core>, now: i64) {
    let due: Vec<(String, Local)> = {
        let m = lock(&core.model);
        let homes = homes_read(&m);
        // A home removed since, turned off or with no forecast device is
        // forgotten.
        lock(&core.energy_forecast.homes).retain(|h, _| homes.contains(h));
        homes
            .into_iter()
            .filter_map(|h| {
                let l = Local::at(m.tz_of(&h), now);
                l.morning(now).then_some((h, l))
            })
            .collect()
    };
    for (home, l) in due {
        if let Err(e) = take_home(core, &home, &l, now).await {
            tracing::warn!("the morning's solar forecast of {home} was not kept: {e}");
        }
    }
}

/// [`take`] for one home in its morning `l`.
async fn take_home(core: &Arc<Core>, home: &str, l: &Local, now: i64) -> Result<(), String> {
    #[cfg(test)]
    if lock(&core.energy_forecast.fail).as_deref() == Some(home) {
        return Err("a test's database error".into());
    }
    let held = lock(&core.energy_forecast.homes)
        .get(home)
        .filter(|(d, _)| *d == l.day)
        .map(|(_, doc)| doc.clone());
    let mut doc = match held {
        Some(doc) => doc,
        None => {
            let (h, day) = (home.to_owned(), l.day);
            core.db
                .call(move |dbs| read(&dbs.home, &h, day))
                .await?
                .unwrap_or_default()
        }
    };
    let new: Vec<Read> = {
        let m = lock(&core.model);
        forecasters(&m, home)
            .into_iter()
            .filter(|d| !doc.devices.iter().any(|r| r.device == d.id))
            .filter_map(|d| read_device(&m, d, (l.start, l.end), now))
            .collect()
    };
    let room = MAX_DEVICES.saturating_sub(doc.devices.len());
    let read_now = !new.is_empty() && room > 0;
    doc.devices.extend(new.into_iter().take(room));
    if read_now {
        let (h, day, d) = (home.to_owned(), l.day, doc.clone());
        core.db.call(move |dbs| write(&dbs.home, &h, day, &d)).await?;
    }
    lock(&core.energy_forecast.homes).insert(home.to_owned(), (l.day, doc));
    Ok(())
}

/// When the task looks next after `now` (ms since 1970): in a minute while
/// a home it reads is in its morning, else at the next such home's 06:00,
/// and at most an hour on, so that a time zone or the clock set anew is
/// looked at again; none while it reads no home.
fn next_look(m: &Model, now: i64) -> Option<i64> {
    let every = i64::try_from(LOOK_EVERY.as_millis()).unwrap_or(60_000);
    let homes = homes_read(m);
    if homes.is_empty() {
        return None;
    }
    let at = homes
        .iter()
        .map(|h| {
            let tz = m.tz_of(h);
            let l = Local::at(tz, now);
            if now < l.from {
                l.from
            } else if now < l.until {
                now + every
            } else {
                Local::of_day(tz, l.day + 1).from
            }
        })
        .fold(now + HOUR, i64::min);
    Some(at)
}

/// Starts the task that reads the forecasts each morning (energy's start
/// and a home's switch turned on call it; it starts once, and only while a
/// home has energy on). With no home on it ends; with none to read it waits
/// for a device or a switch to change.
pub fn start(core: &Arc<Core>) {
    if !super::switch::any(core) || core.energy_forecast.started.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        core.energy_forecast.started.store(false, Ordering::SeqCst);
        return;
    };
    let core = core.clone();
    rt.spawn(async move {
        let stopped = core.stop.notified();
        tokio::pin!(stopped);
        loop {
            if !super::switch::any(&core) {
                core.energy_forecast.started.store(false, Ordering::SeqCst);
                // Turned on meanwhile: this task goes on.
                if !super::switch::any(&core) || core.energy_forecast.started.swap(true, Ordering::SeqCst) {
                    return;
                }
            }
            take(&core, now_ms()).await;
            let now = now_ms();
            let next = next_look(&lock(&core.model), now);
            let wake = core.energy_forecast.wake.notified();
            match next {
                Some(at) => tokio::select! {
                    _ = &mut stopped => return,
                    _ = wake => {}
                    _ = tokio::time::sleep(Duration::from_millis((at - now).max(1000).unsigned_abs())) => {}
                },
                None => tokio::select! {
                    _ = &mut stopped => return,
                    _ = wake => {}
                },
            }
        }
    });
}

// ------------------------------------------------------------------ what it gives

/// `forecast` of `GET /energy` for the period `from` to `to` (ms since
/// 1970) asked by `p` at `now`: the day's, for a period of one local day
/// (`400 bad_request` for a longer one); none for someone who may not have
/// it.
pub(crate) async fn of(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    (from, to): (i64, i64),
    now: i64,
) -> Result<Option<Json>, ApiError> {
    let l = Local::at(tz, from);
    if tz.local_day(to - 1) != l.day {
        let mut e = ApiError::bad_request("include: forecast is for a period of one local day");
        e.field = Some("/include".into());
        return Err(e);
    }
    let sun = Sun::of(core, &p.home);
    let (home, day) = (p.home.clone(), l.day);
    let stored = core.db.call(move |dbs| read(&dbs.home, &home, day)).await?;
    let m = lock(&core.model);
    Ok(answer(&m, p, &sun, stored.as_ref(), &l, now))
}

/// The devices of the home's grid and solar parts: who may see the sun's
/// figures, and so the forecast (here and in tonight's plan, plan.rs).
pub(crate) struct Sun {
    grid: Vec<String>,
    solar: Vec<String>,
}

impl Sun {
    /// A home's, as the live topic counts its parts (it takes the model's
    /// lock itself).
    pub(crate) fn of(core: &Arc<Core>, home: &str) -> Sun {
        let parts = super::live::snapshot(core, home).parts;
        let of_role = |r: Role| -> Vec<String> {
            parts
                .iter()
                .filter(|x| x.role == Some(r))
                .map(|x| x.device.clone())
                .collect()
        };
        Sun {
            grid: of_role(Role::Grid),
            solar: of_role(Role::Solar),
        }
    }

    /// The sun's rule (Decision 25) for `p`: in a home with a solar part,
    /// whether `p` may see a grid part (with none, a solar part), and so
    /// every forecast device's figures or none; `None` in a home with no
    /// solar part, where each forecast device is read by `p`'s right for it
    /// ([`sees`]).
    pub(crate) fn whole_for(&self, m: &Model, p: &Principal) -> Option<bool> {
        if self.solar.is_empty() {
            return None;
        }
        let by = if self.grid.is_empty() {
            &self.solar
        } else {
            &self.grid
        };
        Some(by.iter().any(|d| sees(m, p, d)))
    }
}

/// Whether `p` may read a device's forecast: a device of the home by `p`'s
/// right for it, one no longer in the home by configuring the home.
pub(crate) fn sees(m: &Model, p: &Principal, device: &str) -> bool {
    match m.devices.get(device) {
        Some(d) if d.home == p.home => p.device_right(m, device) >= Right::See,
        _ => p.is_admin() || p.rights.home >= Right::Configure,
    }
}

/// A day's forecast for `p`, by the sun's rule (Decision 25): in a home
/// with a solar part, every device read for whoever may see a grid part
/// (with none, a solar part), and nothing for anyone else; in a home with
/// none, each person the devices they may see, a device no longer in the
/// home for whoever may configure it. With none read for them, why
/// (`missing`).
fn answer(m: &Model, p: &Principal, sun: &Sun, stored: Option<&Day>, l: &Local, now: i64) -> Option<Json> {
    let sees = |device: &str| sees(m, p, device);
    let whole = match sun.whole_for(m, p) {
        Some(false) => return None,
        Some(true) => true,
        None => false,
    };
    let read: Vec<&Read> = stored
        .into_iter()
        .flat_map(|d| d.devices.iter())
        .filter(|r| whole || sees(&r.device))
        .collect();
    if read.is_empty() {
        let any = forecasters(m, &p.home).iter().any(|d| whole || sees(&d.id));
        let missing = if !any {
            "no_device"
        } else if now < l.until {
            "not_yet"
        } else {
            "not_taken"
        };
        return Some(json!({ "missing": missing }));
    }
    let mut hours: BTreeMap<i64, f64> = BTreeMap::new();
    for r in &read {
        for (s, wh) in &r.hours {
            *hours.entry(*s).or_default() += *wh;
        }
    }
    let taken = read.iter().map(|r| r.taken).min().unwrap_or(now);
    let devices: Vec<&str> = read
        .iter()
        .map(|r| r.device.as_str())
        .filter(|d| sees(d))
        .collect();
    Some(json!({
        "taken": format_rfc3339(taken),
        "devices": devices,
        "hours": hours
            .into_iter()
            .take(MAX_HOURS)
            .map(|(s, wh)| json!({ "start": format_rfc3339(s), "wh": round(wh, 1) }))
            .collect::<Vec<_>>(),
        "wh": round(read.iter().map(|r| r.wh).sum(), 1),
    }))
}

#[cfg(test)]
mod tests;
