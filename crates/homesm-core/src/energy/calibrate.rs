//! Calibration by switching (docs/contracts/api.md, "Calibration by
//! switching"; architecture.md, "Energy"): on a person's request only, a part
//! that can take an estimate is switched to its other state and back three
//! times through the command path, and each step is read on the home's meter
//! of its power: the mean of its readings over a window with the part on less
//! the mean with it off, the median of the three offered as the part's
//! estimate, never set here.
//!
//! A job is a task of its own that follows the bus: the meter's readings as
//! they arrive and the part's reports of its state, so nothing polls and the
//! windows are exact timers, of a [`Clock`] that is real time in the core
//! and a test's own in its tests. The part is back only when its report
//! of the state it was found in is heard ([`back`]); the core waits for that
//! before the modules stop ([`stopping`]). Jobs are kept in memory only, at most one
//! running and [`KEEP_ENDED`] ended per home, each ended one for
//! [`KEEP_MS`]: after a restart none is left, and nothing is switched again.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy, Data};
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};
use tokio::sync::Notify;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use super::live::{self, Role};
use super::{MAX_WATTS, can_estimate, colour_share, has};
use crate::api::{ApiError, Auth, Body, Principal, R, St, accepted, ok, visible_device};
use crate::commands::{self, Who};
use crate::core::{Core, lock};
use crate::events::{Event, Topic};
use crate::model::{DeviceRec, Model, Right};

/// The steps of a calibration.
pub const STEPS: u32 = 3;
/// The fewest readings a window takes.
pub const MIN_READINGS: usize = 2;
/// The largest spread inside a window, as a share of the median step.
pub const NOISE_SHARE: f64 = 0.2;
/// The median step at or below which nothing is measured, in watts.
pub const SMALLEST_W: f64 = 2.0;
/// Ended jobs a home keeps, the newest.
pub const KEEP_ENDED: usize = 10;
/// How long an ended job is kept.
pub const KEEP_MS: i64 = 15 * MINUTE;
/// The parts of a home's meter a calibration reads, at most.
pub const MAX_METERS: usize = 8;
/// What a report of a switch is assumed to take, for the job's `ends`.
const ANSWER_GUESS: Duration = Duration::from_secs(1);
/// The switches back a job sends at most, spread over the answer time: the
/// first and two more when one is refused, lost or not reported.
pub const TRIES: u32 = 3;
/// How long the core waits beyond the answer time for the calibrations to
/// put their parts back before the modules stop ([`stopping`]): a switch
/// in flight when the stop came (its module's answer to a command, 5 s at
/// most) and the job's end.
pub const STOP_MARGIN: Duration = Duration::from_secs(6);

/// How long a calibration reads and waits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// A window of the meter's readings.
    pub window: Duration,
    /// The longest wait for the device's report of its new state.
    pub answer: Duration,
    /// The wait after the report, for the part to settle.
    pub settle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            window: Duration::from_secs(15),
            answer: Duration::from_secs(10),
            settle: Duration::from_secs(5),
        }
    }
}

impl Timing {
    /// One step from its first window to the end of its last settling.
    fn step(&self) -> Duration {
        2 * (self.window + self.settle + ANSWER_GUESS)
    }
}

/// What a job waits for, so that a clock can tell its waits apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// A window of the meter's readings.
    Window,
    /// The settling after a report.
    Settle,
    /// The device's report of its new state.
    Answer,
    /// The command path's answer to a switch back.
    Command,
}

/// A deadline as a job waits for it.
pub type Until = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// The clock a job's waits end by: real time in the core ([`RealTime`]);
/// a test's own, which ends them by what its stand-in module sent, so
/// that no test depends on how fast the machine runs.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Ends at `at`, a wait of the kind `what`.
    fn until(&self, what: Wait, at: Instant) -> Until;
    /// A report of the meter's power heard by a job.
    fn heard(&self) {}
}

/// The core's clock: each wait ends at its instant.
#[derive(Debug)]
pub struct RealTime;

impl Clock for RealTime {
    fn until(&self, _: Wait, at: Instant) -> Until {
        Box::pin(tokio::time::sleep_until(at))
    }
}

/// The jobs of every home, oldest first, and the timing they run by.
#[derive(Debug)]
pub struct Calibrations {
    jobs: Vec<Job>,
    /// [`Timing::default`]; a test runs faster.
    pub timing: Timing,
    /// [`RealTime`]; a test drives its own.
    pub clock: Arc<dyn Clock>,
    /// Told each time a job ends, for [`stopping`].
    ended: Arc<Notify>,
}

impl Default for Calibrations {
    fn default() -> Self {
        Calibrations {
            jobs: Vec::new(),
            timing: Timing::default(),
            clock: Arc::new(RealTime),
            ended: Arc::default(),
        }
    }
}

#[derive(Debug)]
struct Job {
    home: String,
    rec: Rec,
    /// Told by `DELETE`.
    stop: Arc<Notify>,
}

/// A job as the API gives it (`EnergyCalibration`).
#[derive(Debug, Clone)]
struct Rec {
    id: String,
    device: String,
    part: String,
    by: String,
    state: &'static str,
    reason: Option<&'static str>,
    message: Option<String>,
    step: u32,
    started: i64,
    ends: i64,
    was_on: bool,
    /// Its brightness, for a part that dims: at the start, then as it was
    /// while measured on.
    level: Option<f64>,
    /// The share of its power at full brightness its estimate counts at,
    /// at the start, then as it was while measured on.
    share: f64,
    measured: Vec<f64>,
    watts: Option<f64>,
    estimate: Option<f64>,
    noise: Option<f64>,
    meters: Vec<(String, String)>,
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

impl Rec {
    fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "device": self.device, "part": self.part, "by": self.by,
            "state": self.state, "step": self.step,
            "started": format_rfc3339(self.started), "ends": format_rfc3339(self.ends),
            "was_on": self.was_on,
            "measured_w": self.measured.iter().map(|x| round1(*x)).collect::<Vec<_>>(),
            "meters": self.meters.iter().map(|(d, p)| json!({ "device": d, "part": p })).collect::<Vec<_>>(),
        });
        if let Some(r) = self.reason {
            v["reason"] = json!(r);
        }
        if let Some(m) = &self.message {
            v["message"] = json!(m);
        }
        if let Some(l) = self.level {
            v["level"] = json!(l);
        }
        if let Some(w) = self.watts {
            v["watts"] = json!(round1(w));
        }
        if let Some(w) = self.estimate {
            v["estimate_w"] = json!(round1(w));
        }
        if let Some(n) = self.noise {
            v["noise_w"] = json!(round1(n));
        }
        v
    }
}

impl Calibrations {
    /// Drops the ended jobs past [`KEEP_MS`], and those of a home beyond
    /// its [`KEEP_ENDED`] newest.
    fn prune(&mut self, now: i64) {
        self.jobs
            .retain(|j| j.rec.state == "running" || now - j.rec.ends < KEEP_MS);
        let mut homes: Vec<String> = self.jobs.iter().map(|j| j.home.clone()).collect();
        homes.sort();
        homes.dedup();
        for h in homes {
            let ended = self
                .jobs
                .iter()
                .filter(|j| j.home == h && j.rec.state != "running")
                .count();
            let mut extra = ended.saturating_sub(KEEP_ENDED);
            self.jobs.retain(|j| {
                if extra > 0 && j.home == h && j.rec.state != "running" {
                    extra -= 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.rec.id == id)
    }
}

// ------------------------------------------------------------------ the home's meter

/// The parts of a home's meter of its power that a calibration reads, by
/// device and part, at most [`MAX_METERS`]: its parts with the role `grid`
/// that measure power, else its parts with the role `home` that do, by the
/// roles as the live topic reads them ([`live::counting`]: each part's
/// effective role, energy/roles.rs); a calibration adds up the latest power
/// of each part.
pub(crate) fn home_meter(m: &Model, home: &str) -> Vec<(String, String)> {
    let devices: Vec<&DeviceRec> = m.devices.values().filter(|d| d.home == home && own(d)).collect();
    let set = super::roles::SetRoles::of(m, home);
    let role_of = |d: &DeviceRec, part: &str| live::counting(m, &set, d, part).role;
    let with = |role: Role| -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = devices
            .iter()
            .flat_map(|d| {
                d.info
                    .parts
                    .iter()
                    .filter(|p| role_of(d, &p.part) == Some(role) && has(d, &p.part, "power_measurement"))
                    .map(|p| (d.id.clone(), p.part.clone()))
            })
            .collect();
        out.sort();
        out.truncate(MAX_METERS);
        out
    };
    let grid = with(Role::Grid);
    if grid.is_empty() { with(Role::Home) } else { grid }
}

/// A device of the home's own: not a helper, a list or another home's.
fn own(d: &DeviceRec) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE
    )
}

/// The home's meter as `p` may read it: every part of it, when `p` may see
/// each one; none otherwise.
fn meter_for(m: &Model, p: &Principal) -> Vec<(String, String)> {
    let parts = home_meter(m, &p.home);
    if parts.iter().all(|(d, _)| p.device_right(m, d) >= Right::See) {
        parts
    } else {
        Vec::new()
    }
}

// ------------------------------------------------------------------ the part

/// The part's state as the model holds it: on, off, or not known.
fn on_in(m: &Model, device: &str, part: &str) -> Option<bool> {
    match m
        .values
        .get(&(device.to_owned(), part.to_owned(), "onoff".into(), "on".into()))
        .map(|s| &s.data)
    {
        Some(Data::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// A part's brightness, for one that dims, and the share of its power at
/// full brightness its estimate counts at now (energy.rs): its brightness
/// and its colour, for a light that dims or has a colour; 1 for any other.
fn share_now(m: &Model, d: &DeviceRec, part: &str) -> (Option<f64>, f64) {
    let level = has(d, part, "level")
        .then(|| {
            m.values
                .get(&(d.id.clone(), part.to_owned(), "level".into(), "level".into()))
                .and_then(|x| x.data.as_f64())
        })
        .flatten()
        .map(|l| l.clamp(0.0, 100.0));
    let by_level = d.part_kind(part) == "light" && (has(d, part, "level") || has(d, part, "color"));
    let share = if by_level {
        level.unwrap_or(100.0) / 100.0 * colour_share(m, &d.id, part)
    } else {
        1.0
    };
    (level, share)
}

// ------------------------------------------------------------------ the API

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    device: String,
    part: String,
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/calibrate", get(list).post(start))
        .route("/energy/calibrate/{id}", get(one).delete(stop))
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    let m = lock(&core.model);
    let meters = meter_for(&m, &p);
    let mut c = lock(&core.calibrations);
    c.prune(now_ms());
    let jobs: Vec<Json> = c
        .jobs
        .iter()
        .rev()
        .filter(|j| j.home == p.home && p.device_right(&m, &j.rec.device) >= Right::See)
        .map(|j| j.rec.json())
        .collect();
    ok(json!({
        "meters": meters.iter().map(|(d, pt)| json!({ "device": d, "part": pt })).collect::<Vec<_>>(),
        "jobs": jobs,
    }))
}

/// The job `id` of `p`'s home, of a device `p` may see.
fn found(core: &Core, p: &Principal, id: &str) -> Result<(Rec, Arc<Notify>), ApiError> {
    let m = lock(&core.model);
    let mut c = lock(&core.calibrations);
    c.prune(now_ms());
    c.jobs
        .iter()
        .find(|j| j.rec.id == id && j.home == p.home && p.device_right(&m, &j.rec.device) >= Right::See)
        .map(|j| (j.rec.clone(), j.stop.clone()))
        .ok_or_else(|| ApiError::not_found("calibration"))
}

async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    ok(found(&core, &p, &id)?.0.json())
}

async fn stop(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    let (rec, stop) = found(&core, &p, &id)?;
    visible_device(&core, &p, &rec.device, Right::Control)?;
    if rec.state == "running" {
        stop.notify_one();
    }
    ok(rec.json())
}

async fn start(State(core): St, Auth(p): Auth, Body(b): Body<New>) -> R {
    accepted(begin(&core, &p, &b.device, &b.part)?)
}

/// Checks a calibration of `device`'s `part` for `p` and starts it: the
/// job, at its first step.
fn begin(core: &Arc<Core>, p: &Principal, device: &str, part: &str) -> Result<Json, ApiError> {
    visible_device(core, p, device, Right::Configure)?;
    let (was_on, level, share, meters) = {
        let m = lock(&core.model);
        let d = m
            .devices
            .get(device)
            .ok_or_else(|| ApiError::not_found("device"))?;
        if d.home != p.home {
            return Err(ApiError::invalid(
                "/device",
                "only a device of the home's own is measured on its meter",
            ));
        }
        if !d.info.parts.iter().any(|x| x.part == part) {
            return Err(ApiError::invalid("/part", "the device has no such part"));
        }
        if !can_estimate(d, part) {
            return Err(ApiError::invalid(
                "/part",
                "only a part that switches on and off and measures neither power nor energy takes an estimate",
            ));
        }
        // The kinds the power hunt never offers (keep_on.rs).
        if super::keep_on::needed_on(d, part) {
            return Err(ApiError::invalid(
                "/part",
                "this device stays on: it is of a kind the home needs on, never switched to be measured",
            ));
        }
        let meters = meter_for(&m, p);
        if meters.is_empty() {
            return Err(ApiError::invalid(
                "/device",
                "the home has no meter of its power that you may see: a grid part that measures power",
            ));
        }
        if d.info.availability == homesm_protocol::Availability::Offline {
            return Err(ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "device_unavailable",
                "the device cannot be reached",
            ));
        }
        let Some(was_on) = on_in(&m, device, part) else {
            return Err(ApiError::invalid(
                "/part",
                "its state is not known yet: switch it once, then measure it",
            ));
        };
        let (level, share) = share_now(&m, d, part);
        (was_on, level, share, meters)
    };
    let now = now_ms();
    let (rec, stop, timing, clock) = {
        let mut c = lock(&core.calibrations);
        c.prune(now);
        if c.jobs
            .iter()
            .any(|j| j.home == p.home && j.rec.state == "running")
        {
            return Err(ApiError::conflict(
                "a calibration runs in the home: one at a time",
            ));
        }
        let timing = c.timing;
        let clock = c.clock.clone();
        let rec = Rec {
            id: homesm_base::ids::new("cal_"),
            device: device.to_owned(),
            part: part.to_owned(),
            by: p.person.clone(),
            state: "running",
            reason: None,
            message: None,
            step: 1,
            started: now,
            ends: now + STEPS as i64 * timing.step().as_millis() as i64,
            was_on,
            level,
            share,
            measured: Vec::new(),
            watts: None,
            estimate: None,
            noise: None,
            meters,
        };
        let stop = Arc::new(Notify::new());
        c.jobs.push(Job {
            home: p.home.clone(),
            rec: rec.clone(),
            stop: stop.clone(),
        });
        (rec, stop, timing, clock)
    };
    let job = Run {
        id: rec.id.clone(),
        device: rec.device.clone(),
        part: rec.part.clone(),
        was_on,
        meters: rec.meters.clone(),
        who: p.who(),
        cause: Cause {
            by: CauseBy::Person,
            id: Some(p.person.clone()),
            parent: Some(rec.id.clone()),
        },
        timing,
        clock,
        stop,
    };
    tokio::spawn(run(core.clone(), job));
    Ok(rec.json())
}

// ------------------------------------------------------------------ the job

/// What a running job needs.
struct Run {
    id: String,
    device: String,
    part: String,
    was_on: bool,
    meters: Vec<(String, String)>,
    who: Who,
    cause: Cause,
    timing: Timing,
    clock: Arc<dyn Clock>,
    stop: Arc<Notify>,
}

/// How a job ended before its result.
#[derive(Debug, Clone, PartialEq)]
enum End {
    /// `DELETE`.
    Stopped,
    /// The core stops.
    CoreStops,
    /// The part's state changed by anyone else.
    Changed,
    /// The device did not report its new state.
    NoAnswer,
    /// The switch was refused or not sent.
    CommandFailed(String),
    /// A window had fewer than [`MIN_READINGS`].
    MeterSlow,
    /// The switch back was not reported and the model does not hold the
    /// part as it was found: it may still be in its other state.
    NotBack,
}

/// What the bus said, for a job.
enum Heard {
    /// The part's state.
    State(bool),
    /// The home's power, the latest of each meter part added up.
    Power(f64),
}

/// A job's ears: the bus, the latest power of each meter part since the
/// window began, and what stops it.
struct Watch<'a> {
    rx: crate::events::Shown,
    device: String,
    part: String,
    meters: Vec<(String, String)>,
    /// Each meter part's power reported since the window began: a reading
    /// counts once every one has reported, never with a value held from
    /// before it.
    latest: Vec<Option<f64>>,
    /// What its waits end by.
    clock: Arc<dyn Clock>,
    stop: Arc<Notify>,
    core_stop: std::pin::Pin<Box<tokio::sync::futures::Notified<'a>>>,
    /// Stops are no longer heard: the part is being put back.
    deaf: bool,
}

enum Ev {
    Heard(Vec<Heard>),
    Time,
    Stop(End),
}

impl Watch<'_> {
    /// What one event of the bus says of the part and the meter: its
    /// reports of the part's state, and one reading of the home's power
    /// after every record of the meter's parts in it is taken, once each
    /// part has reported since the window began. A record whose quality is
    /// not fresh (a stale re-publication, a device away) says nothing.
    fn hear(&mut self, ev: &Event) -> Vec<Heard> {
        let Topic::Values { device, readings, .. } = &ev.topic else {
            return Vec::new();
        };
        let target = *device == self.device;
        let meter = self.meters.iter().any(|(d, _)| d == device);
        if !target && !meter {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut power = false;
        for r in readings.list() {
            if r["quality"].as_str() != Some(homesm_base::Quality::Fresh.as_str()) {
                continue;
            }
            let (Some(part), Some(cap), Some(value)) =
                (r["part"].as_str(), r["capability"].as_str(), r["value"].as_str())
            else {
                continue;
            };
            if target && part == self.part && cap == "onoff" && value == "on" {
                if let Some(b) = r["data"].as_bool() {
                    out.push(Heard::State(b));
                }
                continue;
            }
            if cap != "power_measurement" || value != "power" {
                continue;
            }
            let Some(x) = r["data"].as_f64().filter(|x| x.is_finite()) else {
                continue;
            };
            if let Some(i) = self.meters.iter().position(|(d, p)| d == device && p == part) {
                self.latest[i] = Some(x);
                power = true;
            }
        }
        if power {
            if self.latest.iter().all(Option::is_some) {
                out.push(Heard::Power(self.latest.iter().flatten().sum()));
            }
            self.clock.heard();
        }
        out
    }

    /// The next thing heard, `until` passing, or a stop.
    async fn next(&mut self, until: &mut Until) -> Ev {
        let deaf = self.deaf;
        let r = tokio::select! {
            r = self.rx.recv() => r,
            () = until.as_mut() => return Ev::Time,
            () = self.stop.notified(), if !deaf => return Ev::Stop(End::Stopped),
            () = &mut self.core_stop, if !deaf => return Ev::Stop(End::CoreStops),
        };
        match r {
            Ok(ev) => Ev::Heard(self.hear(&ev)),
            // Readings missed: the windows have fewer.
            Err(RecvError::Lagged(_)) => Ev::Heard(Vec::new()),
            Err(RecvError::Closed) => Ev::Stop(End::CoreStops),
        }
    }

    /// The meter's readings for `d`, with the part in the state `on`: one
    /// that says otherwise ends the job; `what`: a window or the settling.
    /// Only what each meter part reports from its start counts.
    async fn window(&mut self, what: Wait, d: Duration, on: bool) -> Result<Vec<f64>, End> {
        let mut until = self.clock.until(what, Instant::now() + d);
        self.latest.iter_mut().for_each(|x| *x = None);
        let mut got = Vec::new();
        loop {
            match self.next(&mut until).await {
                Ev::Time => return Ok(got),
                Ev::Stop(e) => return Err(e),
                Ev::Heard(list) => {
                    for h in list {
                        match h {
                            Heard::State(b) if b != on => return Err(End::Changed),
                            Heard::State(_) => {}
                            Heard::Power(x) => got.push(x),
                        }
                    }
                }
            }
        }
    }

    /// Waits up to `d` for the part to report the state `on`; a report of
    /// the state before is the one it was in.
    async fn report(&mut self, d: Duration, on: bool) -> Result<(), End> {
        let mut until = self.clock.until(Wait::Answer, Instant::now() + d);
        loop {
            match self.next(&mut until).await {
                Ev::Time => return Err(End::NoAnswer),
                Ev::Stop(e) => return Err(e),
                Ev::Heard(list) => {
                    if list.iter().any(|h| matches!(h, Heard::State(b) if *b == on)) {
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len().max(1) as f64
}

/// The highest reading less the lowest.
fn spread(x: &[f64]) -> f64 {
    let hi = x.iter().copied().fold(f64::MIN, f64::max);
    let lo = x.iter().copied().fold(f64::MAX, f64::min);
    if x.is_empty() { 0.0 } else { hi - lo }
}

/// The three steps judged: the median, and why it is refused, if it is:
/// two steps of three or more not above zero (`unclear`), a median of at
/// most [`SMALLEST_W`] (`too_small`), a noise above [`NOISE_SHARE`] of
/// the median (`noisy`).
fn judge(steps: &[f64], noise: f64) -> (f64, Option<&'static str>) {
    let mut s = steps.to_vec();
    s.sort_by(f64::total_cmp);
    let median = s.get(s.len() / 2).copied().unwrap_or(0.0);
    let reason = if steps.iter().filter(|x| **x <= 0.0).count() >= 2 {
        Some("unclear")
    } else if median <= SMALLEST_W {
        Some("too_small")
    } else if noise > NOISE_SHARE * median {
        Some("noisy")
    } else {
        None
    };
    (median, reason)
}

/// Changes the job's record.
fn update(core: &Core, id: &str, f: impl FnOnce(&mut Rec)) {
    if let Some(j) = lock(&core.calibrations).get_mut(id) {
        f(&mut j.rec);
    }
}

/// Sends the part to `on` through the command path, as the person.
async fn switch(core: &Arc<Core>, job: &Run, on: bool) -> Result<(), End> {
    commands::command(
        core,
        &job.who,
        &job.device,
        &job.part,
        "onoff",
        if on { "turn_on" } else { "turn_off" },
        &Map::new(),
        job.timing.answer.as_millis() as u64,
        job.cause.clone(),
        None,
    )
    .await
    .map(|_| ())
    .map_err(|e| End::CommandFailed(e.message))
}

/// Puts the part back in the state it was found in and waits for its
/// report: [`TRIES`] switches at most, spread over the answer time, the next
/// sent when the one before was refused (the module not running, outside
/// the asker's hours), lost or not reported in its share of it. Stops are
/// not heard meanwhile. Back when the report is heard; else when the model
/// holds the part in that state at the end of the answer time (a device
/// that never reported leaving it), and not back otherwise.
async fn back(core: &Arc<Core>, job: &Run, w: &mut Watch<'_>) -> bool {
    let deaf = std::mem::replace(&mut w.deaf, true);
    let start = Instant::now();
    let end = start + job.timing.answer;
    let mut heard = false;
    'tries: for k in 1..=TRIES {
        let next = start + job.timing.answer * k / TRIES;
        // Refused or cut short, it is tried again at its time.
        let cut = job.clock.until(Wait::Command, end);
        tokio::select! {
            r = switch(core, job, job.was_on) => {
                if let Err(e) = r {
                    tracing::info!(job = %job.id, "a calibration's switch back was refused: {e:?}");
                }
            }
            () = cut => {}
        }
        let mut until = job.clock.until(Wait::Answer, next);
        loop {
            match w.next(&mut until).await {
                Ev::Time => break,
                Ev::Stop(_) => break 'tries,
                Ev::Heard(list) => {
                    if list
                        .iter()
                        .any(|h| matches!(h, Heard::State(b) if *b == job.was_on))
                    {
                        heard = true;
                        break 'tries;
                    }
                }
            }
        }
    }
    w.deaf = deaf;
    heard || on_in(&lock(&core.model), &job.device, &job.part) == Some(job.was_on)
}

async fn run(core: Arc<Core>, job: Run) {
    let mut w = Watch {
        rx: core.bus.subscribe_shown(),
        device: job.device.clone(),
        part: job.part.clone(),
        meters: job.meters.clone(),
        latest: vec![None; job.meters.len()],
        clock: job.clock.clone(),
        stop: job.stop.clone(),
        core_stop: Box::pin(core.stop.notified()),
        deaf: false,
    };
    // Its state read again once the job listens: a switch since `begin`
    // read it is anyone else's, and nothing is switched.
    let found = on_in(&lock(&core.model), &job.device, &job.part);
    let ended = if found == Some(job.was_on) {
        let mut away = false;
        let ended = measure(&core, &job, &mut w, &mut away).await;
        // Back as it was found, but when anyone else changed it or the
        // switches back were tried already.
        if away && !matches!(ended, Err(End::Changed | End::NotBack)) && !back(&core, &job, &mut w).await {
            Err(End::NotBack)
        } else {
            ended
        }
    } else {
        Err(End::Changed)
    };
    let now = now_ms();
    update(&core, &job.id, |r| {
        r.ends = now;
        match &ended {
            Ok(()) => {
                let (median, reason) = judge(&r.measured, r.noise.unwrap_or(0.0));
                r.watts = Some(median);
                match reason {
                    None => {
                        r.state = "done";
                        let share = if r.share >= 0.01 { r.share } else { 1.0 };
                        r.estimate = Some((median / share).min(MAX_WATTS));
                    }
                    Some(why) => {
                        r.state = "refused";
                        r.reason = Some(why);
                    }
                }
            }
            Err(e) => {
                let (state, reason) = match e {
                    End::Stopped | End::CoreStops => ("interrupted", "stopped"),
                    End::Changed => ("interrupted", "changed"),
                    End::NoAnswer => ("failed", "no_answer"),
                    End::CommandFailed(m) => {
                        r.message = Some(m.clone());
                        ("failed", "command_failed")
                    }
                    End::MeterSlow => ("refused", "meter_slow"),
                    End::NotBack => ("failed", "not_back"),
                };
                r.state = state;
                r.reason = Some(reason);
            }
        }
    });
    lock(&core.calibrations).ended.notify_waiters();
    tracing::info!(job = %job.id, device = %job.device, "a calibration by switching ended: {ended:?}");
}

/// The three steps; `away` says the part was switched away from the state
/// it was found in and its report of that state is not heard again yet.
async fn measure(core: &Arc<Core>, job: &Run, w: &mut Watch<'_>, away: &mut bool) -> Result<(), End> {
    let t = job.timing;
    let mut noise: f64 = 0.0;
    for step in 1..=STEPS {
        let ends = now_ms() + (STEPS - step + 1) as i64 * t.step().as_millis() as i64;
        update(core, &job.id, |r| {
            r.step = step;
            r.ends = ends;
        });
        let found = w.window(Wait::Window, t.window, job.was_on).await?;
        noise = noise.max(spread(&found));
        update(core, &job.id, |r| r.noise = Some(noise));
        if found.len() < MIN_READINGS {
            return Err(End::MeterSlow);
        }
        if job.was_on {
            measured_on(core, job);
        }
        // A switch refused is not sent: the part did not move.
        switch(core, job, !job.was_on).await?;
        *away = true;
        w.report(t.answer, !job.was_on).await?;
        w.window(Wait::Settle, t.settle, !job.was_on).await?;
        let other = w.window(Wait::Window, t.window, !job.was_on).await?;
        noise = noise.max(spread(&other));
        update(core, &job.id, |r| r.noise = Some(noise));
        if other.len() < MIN_READINGS {
            return Err(End::MeterSlow);
        }
        if !job.was_on {
            measured_on(core, job);
        }
        if !back(core, job, w).await {
            return Err(End::NotBack);
        }
        *away = false;
        w.window(Wait::Settle, t.settle, job.was_on).await?;
        let (on, off) = if job.was_on {
            (&found, &other)
        } else {
            (&other, &found)
        };
        let watts = mean(on) - mean(off);
        update(core, &job.id, |r| r.measured.push(watts));
    }
    Ok(())
}

/// At the end of a window with the part on: its brightness and the share
/// its estimate counts at then, by which the result is offered (a light may
/// come on at another level than it had, as Adaptive Lighting sets it).
fn measured_on(core: &Core, job: &Run) {
    let now = {
        let m = lock(&core.model);
        m.devices.get(&job.device).map(|d| share_now(&m, d, &job.part))
    };
    if let Some((level, share)) = now {
        update(core, &job.id, |r| {
            r.level = level;
            r.share = share;
        });
    }
}

/// Energy turned off in `home` (energy/switch.rs): its running calibration
/// stops as `DELETE` stops it, its part put back as it began.
pub(crate) fn off(core: &Core, home: &str) {
    let c = lock(&core.calibrations);
    for j in c
        .jobs
        .iter()
        .filter(|j| j.home == home && j.rec.state == "running")
    {
        j.stop.notify_one();
    }
}

/// Whether a calibration of `home` runs.
#[cfg(test)]
pub(crate) fn runs_in(core: &Core, home: &str) -> bool {
    lock(&core.calibrations)
        .jobs
        .iter()
        .any(|j| j.home == home && j.rec.state == "running")
}

/// Before the modules stop (lib.rs): asks every running calibration to stop
/// and waits, at most the answer time and [`STOP_MARGIN`], until each has
/// put its part back and ended, so that a stop never leaves a part
/// switched. At once when none runs.
pub async fn stopping(core: &Core) {
    let (ended, until) = {
        let c = lock(&core.calibrations);
        for j in c.jobs.iter().filter(|j| j.rec.state == "running") {
            j.stop.notify_one();
        }
        (c.ended.clone(), Instant::now() + c.timing.answer + STOP_MARGIN)
    };
    loop {
        let told = ended.notified();
        tokio::pin!(told);
        told.as_mut().enable();
        if !lock(&core.calibrations)
            .jobs
            .iter()
            .any(|j| j.rec.state == "running")
        {
            return;
        }
        tokio::select! {
            () = &mut told => {}
            () = tokio::time::sleep_until(until) => {
                tracing::warn!("a calibration still runs as the modules stop");
                return;
            }
        }
    }
}

#[cfg(test)]
#[path = "calibrate_tests.rs"]
mod tests;
