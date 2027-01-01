//! The ready-made energy alerts (docs/contracts/api.md, "The Energy device
//! and ready-made alerts"; the plan's screens piece 9, I1, K3, Decision 14).
//!
//! Evaluated by the core, not stored as rules: one answer clearing every
//! copy, the household's recipients and "That's normal now" are not the
//! rules engine's. Each reads the Energy device's figures (device.rs), or a
//! part's own power for a part left on, so "Make it a rule" (the UI) hands
//! the same check to the rule editor as an ordinary rule.
//!
//! The alerts are [`TABLE`], one line each: a [`Kind`], a line, and its
//! conditions in [`conditions`]. The budget's alert is the budget's own
//! (budget.rs). The capacity peak, a phase overloaded and solar below its
//! forecast are listed only where the home has what they read ([`Has`]). Each home's settings are a document in `home.db`
//! (`energy_alert`); what must outlast a restart of the alerts that fire
//! (the open groups of notifications, the quiet moments, the alerts
//! answered "I'll look" while their condition holds) a document in
//! `state.db` (`energy_alert_state`); what holds and since when, in memory.
//!
//! `far_above_usual` reads the usual (`energy/usual.rs`) through
//! `Figures::above_usual`, worked out every 5 minutes by device.rs with the
//! usual's days' figures kept for the day.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_rules::NotifyAction;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::alert_words::{Said, words};
use super::device::{self, Figures};
use crate::api::{ApiError, Auth, Body, Principal, R, no_content, ok};
use crate::core::{Core, lock};
use crate::groups::Preset;
use crate::model::{Model, Right};

/// `left_on` alerts a home may have.
pub const MAX_LEFT_ON: usize = 200;
/// People in an alert's list.
pub const MAX_PEOPLE: usize = 100;
/// "That's normal now" keeps a protective alert quiet this long.
pub const QUIET_PROTECTIVE: i64 = 7 * DAY;
/// The cause of every alert's notification.
pub const CAUSE_ID: &str = "energy_alert";
/// Far above usual: only while today's usual by now is at least this, in Wh.
pub const USUAL_AT_LEAST_WH: f64 = 1000.0;
/// The format of both documents.
const FORMAT: u32 = 1;
const LEFT_ON: &str = "left_on";

/// What an alert watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LeftOn,
    MeterSilent,
    FarAboveUsual,
    PriceAbove,
    WaterRunning,
    CapacityPeak,
    PhaseOverload,
    SolarBelowForecast,
}

/// How long "That's normal now" keeps an alert quiet for its cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    /// To the next local midnight.
    NextDay,
    /// [`QUIET_PROTECTIVE`].
    Week,
}

/// One line of the table of alerts.
#[derive(Debug, Clone, Copy)]
pub struct Line {
    pub kind: Kind,
    /// The kind's word in the API; also the id of an alert a home has one of.
    pub word: &'static str,
    pub protective: bool,
    /// Its limits at first.
    pub limits: Limits,
    pub quiet: Quiet,
}

/// The alerts, one line each.
pub const TABLE: [Line; 8] = [
    Line {
        kind: Kind::LeftOn,
        word: LEFT_ON,
        protective: true,
        limits: Limits {
            watts: Some(50.0),
            minutes: Some(180),
            percent: None,
            price: None,
            share: None,
        },
        quiet: Quiet::Week,
    },
    Line {
        kind: Kind::MeterSilent,
        word: "meter_silent",
        protective: true,
        limits: Limits {
            watts: None,
            minutes: Some(60),
            percent: None,
            price: None,
            share: None,
        },
        quiet: Quiet::Week,
    },
    Line {
        kind: Kind::FarAboveUsual,
        word: "far_above_usual",
        protective: false,
        limits: Limits {
            watts: None,
            minutes: None,
            percent: Some(50.0),
            price: None,
            share: None,
        },
        quiet: Quiet::NextDay,
    },
    Line {
        kind: Kind::PriceAbove,
        word: "price_above",
        protective: false,
        limits: Limits {
            watts: None,
            minutes: None,
            percent: None,
            price: None,
            share: None,
        },
        quiet: Quiet::NextDay,
    },
    Line {
        kind: Kind::WaterRunning,
        word: "water_running",
        protective: true,
        limits: Limits {
            watts: None,
            minutes: Some(30),
            percent: None,
            price: None,
            share: None,
        },
        quiet: Quiet::Week,
    },
    Line {
        kind: Kind::CapacityPeak,
        word: "capacity_peak",
        protective: false,
        limits: Limits::NONE,
        quiet: Quiet::NextDay,
    },
    Line {
        kind: Kind::PhaseOverload,
        word: "phase_overload",
        protective: true,
        limits: Limits {
            watts: None,
            minutes: Some(2),
            percent: Some(100.0),
            price: None,
            share: None,
        },
        quiet: Quiet::Week,
    },
    Line {
        kind: Kind::SolarBelowForecast,
        word: "solar_below_forecast",
        protective: false,
        limits: Limits {
            watts: None,
            minutes: Some(60),
            percent: None,
            price: None,
            share: Some(0.5),
        },
        quiet: Quiet::NextDay,
    },
];

/// The fields of the limits each kind has.
fn fields(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::LeftOn => &["watts", "minutes"],
        Kind::MeterSilent => &["minutes"],
        Kind::FarAboveUsual => &["percent"],
        Kind::PriceAbove => &["price"],
        Kind::WaterRunning => &["minutes"],
        Kind::CapacityPeak => &[],
        Kind::PhaseOverload => &["percent", "minutes"],
        Kind::SolarBelowForecast => &["share", "minutes"],
    }
}

/// An alert's limits: those of its kind (`EnergyAlertLimits`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<f64>,
}

impl Limits {
    const NONE: Limits = Limits {
        watts: None,
        minutes: None,
        percent: None,
        price: None,
        share: None,
    };
    /// These over `under`: each given one wins.
    fn over(self, under: Limits) -> Limits {
        Limits {
            watts: self.watts.or(under.watts),
            minutes: self.minutes.or(under.minutes),
            percent: self.percent.or(under.percent),
            price: self.price.or(under.price),
            share: self.share.or(under.share),
        }
    }
    fn is_empty(&self) -> bool {
        *self == Limits::default()
    }
    /// Its kind's fields as the API gives them, one not set as null.
    fn json(&self, kind: Kind) -> Json {
        let mut v = serde_json::Map::new();
        for f in fields(kind) {
            let x = match *f {
                "watts" => self.watts.map(|x| json!(x)),
                "minutes" => self.minutes.map(|x| json!(x)),
                "percent" => self.percent.map(|x| json!(x)),
                "share" => self.share.map(|x| json!(x)),
                _ => self.price.map(|x| json!(x)),
            };
            v.insert((*f).to_owned(), x.unwrap_or(Json::Null));
        }
        Json::Object(v)
    }
    /// Refuses a limit its kind does not have, and one out of range.
    fn check(&self, kind: Kind, at: &str) -> Result<(), ApiError> {
        let has = fields(kind);
        let given = [
            ("watts", self.watts.is_some()),
            ("minutes", self.minutes.is_some()),
            ("percent", self.percent.is_some()),
            ("price", self.price.is_some()),
            ("share", self.share.is_some()),
        ];
        for (f, set) in given {
            if set && !has.contains(&f) {
                return Err(ApiError::invalid(
                    format!("{at}/{f}"),
                    "this alert has no such limit",
                ));
            }
        }
        let bad = |f: &str, why: &str| Err(ApiError::invalid(format!("{at}/{f}"), why));
        if self.watts.is_some_and(|w| !(w > 0.0 && w <= 100_000.0)) {
            return bad("watts", "more than 0 and at most 100,000");
        }
        if self.minutes.is_some_and(|x| !(1..=10_080).contains(&x)) {
            return bad("minutes", "1 to 10,080");
        }
        if self.percent.is_some_and(|x| !(1.0..=10_000.0).contains(&x)) {
            return bad("percent", "1 to 10,000");
        }
        if self.price.is_some_and(|x| !(-100_000.0..=100_000.0).contains(&x)) {
            return bad("price", "-100,000 to 100,000");
        }
        if self.share.is_some_and(|x| !(x > 0.0 && x <= 1.0)) {
            return bad("share", "more than 0 and at most 1");
        }
        Ok(())
    }
}

/// The device part a `left_on` watches; none for the other alerts.
pub type Watched = Option<(String, String)>;

/// The line of an alert's id, with the device part of a `left_on`.
pub fn line_of(id: &str) -> Option<(&'static Line, Watched)> {
    if let Some(rest) = id.strip_prefix("left_on:") {
        let (device, part) = rest.split_once(':')?;
        let ok = device.starts_with("d_") && !part.is_empty() && !part.contains(['/', ':']);
        return ok.then(|| (&TABLE[0], Some((device.to_owned(), part.to_owned()))));
    }
    TABLE
        .iter()
        .find(|l| l.kind != Kind::LeftOn && l.word == id)
        .map(|l| (l, None))
}

// ------------------------------------------------------------------ what is kept

/// One alert's settings for the home.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Setting {
    /// A protective alert: whether it is checked.
    #[serde(default)]
    on: bool,
    /// The home's limits, those given; the line's fill the rest.
    #[serde(default, skip_serializing_if = "Limits::is_empty")]
    limits: Limits,
    /// Who it reaches in place of the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    people: Option<Vec<String>>,
    /// A nudge: who turned it on for themselves, each with their own
    /// limits (none given: empty).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    mine: BTreeMap<String, Limits>,
}

/// A home's settings (`energy_alert`), keyed by the alerts' ids.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Doc {
    format: u32,
    #[serde(default)]
    alerts: BTreeMap<String, Setting>,
}

/// An alert that fired: the notifications of its group, whom they went to,
/// and what it fired for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Open {
    alert: String,
    cause: String,
    since: i64,
    notes: Vec<String>,
    to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    part: Option<String>,
}

/// An alert kept quiet for a cause until a moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Quieted {
    alert: String,
    cause: String,
    until: i64,
}

/// What outlasts a restart (`energy_alert_state`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Lasting {
    format: u32,
    #[serde(default)]
    open: Vec<Open>,
    #[serde(default)]
    quiet: Vec<Quieted>,
    /// Answered "I'll look": silent until its condition clears.
    #[serde(default)]
    looked: Vec<(String, String)>,
    /// Fired once for its hour or quarter hour (the capacity peak): not
    /// again for that cause until then, whether it cleared or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    once: Vec<Quieted>,
}

/// Since when a condition holds, and the energy a part drew meanwhile.
#[derive(Debug, Clone, Copy, Default)]
struct Hold {
    since: i64,
    last: i64,
    wh: f64,
}

/// A home's alerts in memory.
#[derive(Debug, Default)]
struct Home {
    doc: Doc,
    lasting: Lasting,
    holding: HashMap<(String, String), Hold>,
}

/// Every home's alerts (device.rs, `State`).
#[derive(Debug, Default)]
pub(crate) struct Alerts {
    homes: Mutex<HashMap<String, Home>>,
    /// Whether the settings and states were read; `loading` holds one read
    /// at a time.
    loaded: std::sync::atomic::AtomicBool,
    loading: tokio::sync::Mutex<()>,
    /// One change of the settings at a time, read, changed and written
    /// whole, so two people's never undo each other.
    writing: tokio::sync::Mutex<()>,
}

/// Reads every home's settings and lasting state, once: a read that fails
/// is tried again by the next caller, never kept as empty documents.
pub(crate) async fn load(core: &Arc<Core>) -> Result<(), ApiError> {
    let a = &core.energy_device.alerts;
    if a.loaded.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    let _one = a.loading.lock().await;
    if a.loaded.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    type Rows = (Vec<(String, String)>, Vec<(String, String)>);
    let (docs, states): Rows = core
        .db
        .call(|dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let rows = |c: &rusqlite::Connection, q: &str| -> Result<Vec<(String, String)>, String> {
                let mut st = c.prepare(q).map_err(e)?;
                let out = st
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(e)?
                    .flatten()
                    .collect();
                Ok(out)
            };
            Ok((
                rows(&dbs.home, "SELECT home, doc FROM energy_alert")?,
                rows(&dbs.state, "SELECT home, doc FROM energy_alert_state")?,
            ))
        })
        .await?;
    let mut homes = lock(&a.homes);
    for (home, doc) in docs {
        if let Ok(d) = serde_json::from_str::<Doc>(&doc) {
            homes.entry(home).or_default().doc = d;
        }
    }
    for (home, doc) in states {
        if let Ok(l) = serde_json::from_str::<Lasting>(&doc) {
            homes.entry(home).or_default().lasting = l;
        }
    }
    a.loaded.store(true, std::sync::atomic::Ordering::Release);
    Ok(())
}

/// As at a restart: what is in memory goes, and the next caller reads what
/// was kept.
#[cfg(test)]
pub(crate) fn forget(core: &Core) {
    let a = &core.energy_device.alerts;
    lock(&a.homes).clear();
    a.loaded.store(false, std::sync::atomic::Ordering::Release);
}

fn save_lasting(core: &Core, home: &str, l: &Lasting) {
    let (home, doc) = (home.to_owned(), serde_json::to_string(l).unwrap_or_default());
    core.db.post(move |dbs| {
        let _ = dbs.state.execute(
            "INSERT OR REPLACE INTO energy_alert_state (home, doc) VALUES (?1, ?2)",
            params![home, doc],
        );
    });
}

async fn save_doc(core: &Arc<Core>, home: &str, d: &Doc) -> Result<(), ApiError> {
    let (home, doc) = (home.to_owned(), serde_json::to_string(d).unwrap_or_default());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO energy_alert (home, doc) VALUES (?1, ?2)",
                    params![home, doc],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    Ok(())
}

/// A home was removed: its Energy device, settings and state go with it.
pub(crate) async fn home_removed(core: &Arc<Core>, home: &str) -> Result<(), ApiError> {
    let id = device::of_home(&lock(&core.model), home);
    if let Some(id) = id {
        core.forget_device(&id);
    }
    home_cleared(core, home).await
}

/// Energy turned off in `home` (energy/switch.rs): its open alerts close as
/// cleared and what held is forgotten; its settings and quiet moments stay.
pub(crate) fn off(core: &Arc<Core>, home: &str) {
    let notes: Vec<String> = {
        let mut homes = lock(&core.energy_device.alerts.homes);
        let Some(h) = homes.get_mut(home) else { return };
        h.holding.clear();
        let notes: Vec<String> = h.lasting.open.drain(..).flat_map(|o| o.notes).collect();
        if !notes.is_empty() {
            save_lasting(core, home, &h.lasting);
        }
        notes
    };
    close(core, &notes, "cleared");
}

/// A quiet moment of an alert for a cause until `until`, as "That's normal
/// now" leaves one, for a test.
#[cfg(test)]
pub(crate) fn test_quiet(core: &Core, home: &str, alert: &str, cause: &str, until: i64) {
    lock(&core.energy_device.alerts.homes)
        .entry(home.to_owned())
        .or_default()
        .lasting
        .quiet
        .push(Quieted {
            alert: alert.to_owned(),
            cause: cause.to_owned(),
            until,
        });
}

/// What of `home`'s alerts moves by time alone: whether a condition holds
/// that has not fired (it fires once it has held long enough), and the
/// first moment a quiet or a once ends (energy/device.rs, `Due`).
pub(crate) fn time_due(core: &Core, home: &str) -> (bool, Option<i64>) {
    let homes = lock(&core.energy_device.alerts.homes);
    let Some(h) = homes.get(home) else {
        return (false, None);
    };
    let waiting = h.holding.keys().any(|k| {
        !h.lasting.looked.contains(k) && !h.lasting.open.iter().any(|o| o.alert == k.0 && o.cause == k.1)
    });
    let until = h
        .lasting
        .quiet
        .iter()
        .chain(&h.lasting.once)
        .map(|q| q.until)
        .min();
    (waiting, until)
}

/// A flat's move-out: its alerts' settings and states and the Energy
/// device's kept figures go, so the device the core makes it anew starts
/// with every value; the home stays.
pub(crate) async fn home_cleared(core: &Arc<Core>, home: &str) -> Result<(), ApiError> {
    lock(&core.energy_device.alerts.homes).remove(home);
    lock(&core.energy_device.homes).remove(home);
    let h = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            dbs.home
                .execute("DELETE FROM energy_alert WHERE home = ?1", params![h])
                .map_err(e)?;
            dbs.state
                .execute("DELETE FROM energy_alert_state WHERE home = ?1", params![h])
                .map_err(e)?;
            Ok(())
        })
        .await?;
    Ok(())
}

// ------------------------------------------------------------------ who gets one

/// Whether a person is in the home's Guests (a group made from that preset,
/// or one inside it).
fn is_guest(m: &Model, home: &str, person: &str) -> bool {
    let scope = crate::groups::scope(m, home);
    m.groups
        .all_of(&scope, person)
        .iter()
        .any(|g| g.preset == Some(Preset::Guests))
}

/// Everyone a protective alert reaches by default: who lives in the home,
/// but those in Young ones and in Guests.
fn default_people(m: &Model, home: &str) -> Vec<String> {
    let mut out: Vec<String> = m
        .people
        .keys()
        .filter(|p| {
            crate::presence::lives_here(m, home, p)
                && !crate::calendars::kids::is_child(m, home, p)
                && !is_guest(m, home, p)
        })
        .cloned()
        .collect();
    out.sort();
    out
}

/// Whether `p` may see the home's Energy device, and the device a part
/// left on is of, named to them (not in a room given to someone else).
fn reaches(m: &Model, p: &Principal, energy: &str, device: Option<&str>) -> bool {
    p.device_right(m, energy) >= Right::See
        && device.is_none_or(|d| {
            p.device_right(m, d) >= Right::See
                && m.devices.get(d).is_some_and(|x| super::rooms::named_to(m, p)(x))
        })
}

/// Whom an alert reaches now, in name order: its list, or its default; only
/// those who may see the Energy device (and a part's device).
fn recipients(
    m: &Model,
    home: &str,
    line: &Line,
    s: &Setting,
    energy: &str,
    device: Option<&str>,
) -> Vec<String> {
    let list = match &s.people {
        Some(l) => l.clone(),
        None if line.protective => default_people(m, home),
        None => s.mine.keys().cloned().collect(),
    };
    let mut out: Vec<String> = list
        .into_iter()
        .filter(|x| device::as_person(m, home, x).is_some_and(|p| reaches(m, &p, energy, device)))
        .collect();
    out.sort();
    out.dedup();
    out
}

// ------------------------------------------------------------------ what holds

/// A condition that holds now: of which alert, for which cause, since when
/// when that is known, for how long it must hold, and whom it reaches.
#[derive(Debug, Clone)]
struct Cond {
    alert: String,
    cause: String,
    line: &'static Line,
    since: Option<i64>,
    hold: i64,
    value: Option<f64>,
    /// The limit it is checked against: a part's watts, a person's price.
    limit: Option<f64>,
    /// The power now, for a part's energy while it holds.
    watts: Option<f64>,
    /// A part's estimate, for its energy while on.
    estimate: Option<f64>,
    device: Option<(String, String)>,
    to: Vec<String>,
    /// Fires once until then (the hour or quarter hour it is of).
    once: Option<i64>,
}

impl Cond {
    /// A condition of an alert of the whole home, with no part.
    fn of(
        alert: &str,
        cause: String,
        line: &'static Line,
        hold: i64,
        value: f64,
        limit: f64,
        to: Vec<String>,
    ) -> Cond {
        Cond {
            alert: alert.to_owned(),
            cause,
            line,
            since: None,
            hold,
            value: Some(value),
            limit: Some(limit),
            watts: None,
            estimate: None,
            device: None,
            to,
            once: None,
        }
    }
}

/// What a home has of the things the later alerts read: a capacity fee, a
/// main fuse with phase currents, solar with a forecast. An alert of a
/// thing the home lacks is not listed.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Has {
    pub capacity: bool,
    pub phases: bool,
    pub solar: bool,
}

impl Has {
    /// Of a home now: the live topic's phases first, then the model's.
    pub(crate) fn of(core: &Arc<Core>, home: &str) -> Has {
        let phases = super::live::snapshot(core, home)
            .phases
            .iter()
            .any(|p| p.load.is_some());
        let m = lock(&core.model);
        Has {
            capacity: super::capacity::of_home(&m, home).is_some(),
            phases,
            solar: super::solar_check::of_home(&m, home),
        }
    }

    /// Whether an alert of this kind is listed.
    fn lists(&self, kind: Kind) -> bool {
        match kind {
            Kind::CapacityPeak => self.capacity,
            Kind::PhaseOverload => self.phases,
            Kind::SolarBelowForecast => self.solar,
            _ => true,
        }
    }
}

/// A number a value has now, when it can be used.
fn number(m: &Model, d: &str, part: &str, cap: &str, value: &str) -> Option<f64> {
    m.values
        .get(&(d.to_owned(), part.to_owned(), cap.to_owned(), value.to_owned()))
        .filter(|s| matches!(s.quality, Quality::Fresh | Quality::Stale))
        .and_then(|s| s.data.as_f64())
}

/// Every condition of the home's alerts that are on and that holds now.
fn conditions(m: &Model, home: &str, h: &Home, f: &Figures, energy: &str) -> Vec<Cond> {
    let mut out = Vec::new();
    for (id, s) in &h.doc.alerts {
        let Some((line, part)) = line_of(id) else { continue };
        let limits = s.limits.over(line.limits);
        match line.kind {
            Kind::LeftOn => {
                let Some((dev, part)) = part else { continue };
                if !s.on {
                    continue;
                }
                let Some(d) = m.devices.get(&dev).filter(|d| d.home == home) else {
                    continue;
                };
                let (holds, since, watts, estimate) = if super::has(d, &part, "power_measurement") {
                    let w = number(m, &dev, &part, "power_measurement", "power");
                    (w.is_some_and(|w| w > limits.watts.unwrap_or(50.0)), None, w, None)
                } else {
                    let est = d
                        .parts
                        .get(&part)
                        .and_then(|o| o.estimate.as_ref())
                        .map(|e| e.watts);
                    let on = m
                        .values
                        .get(&(dev.clone(), part.clone(), "onoff".to_owned(), "on".to_owned()))
                        .filter(|s| {
                            matches!(s.quality, Quality::Fresh | Quality::Stale) && s.data == Data::Bool(true)
                        });
                    (est.is_some() && on.is_some(), on.map(|s| s.since), None, est)
                };
                if !holds {
                    continue;
                }
                out.push(Cond {
                    alert: id.clone(),
                    cause: String::new(),
                    line,
                    since,
                    hold: limits.minutes.unwrap_or(180) * MINUTE,
                    value: watts.or(estimate),
                    limit: limits.watts,
                    watts,
                    estimate,
                    to: recipients(m, home, line, s, energy, Some(&dev)),
                    device: Some((dev, part)),
                    once: None,
                });
            }
            Kind::MeterSilent => {
                if !s.on {
                    continue;
                }
                let to = recipients(m, home, line, s, energy, None);
                for ((dev, part), since) in &f.silent {
                    out.push(Cond {
                        alert: id.clone(),
                        cause: format!("{dev}/{part}"),
                        line,
                        since: *since,
                        hold: limits.minutes.unwrap_or(60) * MINUTE,
                        value: None,
                        limit: None,
                        watts: None,
                        estimate: None,
                        device: Some((dev.clone(), part.clone())),
                        to: to.clone(),
                        once: None,
                    });
                }
            }
            Kind::WaterRunning => {
                // The home's water runs (live.rs): from its run's start.
                let (Some((_, Some(since))), true) = (f.water, s.on) else {
                    continue;
                };
                out.push(Cond {
                    alert: id.clone(),
                    cause: String::new(),
                    line,
                    since: Some(since),
                    hold: limits.minutes.unwrap_or(30) * MINUTE,
                    value: None,
                    limit: None,
                    watts: None,
                    estimate: None,
                    device: None,
                    to: recipients(m, home, line, s, energy, None),
                    once: None,
                });
            }
            Kind::PriceAbove => {
                let Some(price) = f.price_now else { continue };
                // A nudge: each person it reaches with their own limits.
                for person in recipients(m, home, line, s, energy, None) {
                    let own = s.mine.get(&person).copied().unwrap_or_default();
                    let Some(limit) = own.over(limits).price else {
                        continue;
                    };
                    if price > limit {
                        out.push(Cond {
                            alert: id.clone(),
                            cause: person.clone(),
                            line,
                            since: None,
                            hold: 0,
                            value: Some(price),
                            limit: Some(limit),
                            watts: None,
                            estimate: None,
                            device: None,
                            to: vec![person],
                            once: None,
                        });
                    }
                }
            }
            Kind::FarAboveUsual => {
                // From 10:00 local, while today's usual by now is 1 kWh at least.
                let (Some(above), true) = (
                    f.above_usual,
                    f.from_ten && f.usual_wh.is_some_and(|u| u >= USUAL_AT_LEAST_WH),
                ) else {
                    continue;
                };
                for person in recipients(m, home, line, s, energy, None) {
                    let own = s.mine.get(&person).copied().unwrap_or_default();
                    let Some(limit) = own.over(limits).percent else {
                        continue;
                    };
                    if above >= limit {
                        out.push(Cond {
                            alert: id.clone(),
                            cause: person.clone(),
                            line,
                            since: None,
                            hold: 0,
                            value: Some(above),
                            limit: Some(limit),
                            watts: None,
                            estimate: None,
                            device: None,
                            to: vec![person],
                            once: None,
                        });
                    }
                }
            }
            Kind::CapacityPeak => {
                // Before a new peak: the running hour's projection above
                // its threshold (never the kW billed), while
                // there is a threshold; once per hour or quarter hour.
                let Some((_, end, projected, threshold)) = f.capacity.and_then(|c| c.running) else {
                    continue;
                };
                if threshold <= 0.0 || projected <= threshold {
                    continue;
                }
                for person in recipients(m, home, line, s, energy, None) {
                    let mut c = Cond::of(id, person.clone(), line, 0, projected, threshold, vec![person]);
                    c.once = Some(end);
                    out.push(c);
                }
            }
            Kind::PhaseOverload => {
                if !s.on {
                    continue;
                }
                let percent = limits.percent.unwrap_or(100.0);
                let hold = limits.minutes.unwrap_or(2) * MINUTE;
                let to = recipients(m, home, line, s, energy, None);
                for (phase, load) in &f.phases {
                    if *load >= percent {
                        out.push(Cond::of(
                            id,
                            format!("l{phase}"),
                            line,
                            hold,
                            *load,
                            percent,
                            to.clone(),
                        ));
                    }
                }
            }
            Kind::SolarBelowForecast => {
                let Some(ratio) = f.solar_vs_forecast else {
                    continue;
                };
                // A nudge: each person it reaches with their own limits.
                for person in recipients(m, home, line, s, energy, None) {
                    let own = s.mine.get(&person).copied().unwrap_or_default().over(limits);
                    let share = own.share.unwrap_or(0.5);
                    if ratio < share {
                        let hold = own.minutes.unwrap_or(60) * MINUTE;
                        out.push(Cond::of(
                            id,
                            person.clone(),
                            line,
                            hold,
                            ratio,
                            share,
                            vec![person],
                        ));
                    }
                }
            }
        }
    }
    out
}

/// A notification to send: to whom, in their words.
struct Note {
    person: String,
    title: String,
    message: String,
    actions: Vec<NotifyAction>,
}

/// An alert that fires now, with its notifications.
struct Fire {
    open: Open,
    notes: Vec<Note>,
}

/// A text with `{name}`-like keys filled in.
fn fill(text: &str, keys: &[(&str, &str)]) -> String {
    let mut s = text.to_owned();
    for (k, v) in keys {
        s = s.replace(k, v);
    }
    s
}

/// The name a part goes by: its own when it has one, else its device's.
fn part_name(m: &Model, device: &str, part: &str) -> String {
    m.devices.get(device).map_or_else(
        || device.to_owned(),
        |d| {
            d.parts
                .get(part)
                .and_then(|o| o.name.clone())
                .unwrap_or_else(|| d.name.clone())
        },
    )
}

/// The words of an alert's notification for one person: title and message.
fn say(m: &Model, w: &Said, c: &Cond, hold: &Hold, f: &Figures, now: i64) -> (String, String) {
    let currency = f.currency.as_deref();
    let money = |wh: f64| match (f.price_now, currency) {
        (Some(p), Some(cur)) => format!(", {}", w.money(wh / 1000.0 * p, cur)),
        _ => String::new(),
    };
    let time = w.time(now - hold.since);
    match c.line.kind {
        Kind::LeftOn => {
            let (dev, part) = c.device.clone().unwrap_or_default();
            let name = part_name(m, &dev, &part);
            let wh = match c.estimate {
                Some(e) => e * (now - hold.since) as f64 / HOUR as f64,
                None => hold.wh,
            };
            let title = fill(w.left_on_title, &[("{name}", &name)]);
            let keys = [
                ("{name}", name.as_str()),
                ("{time}", time.as_str()),
                ("{energy}", &w.energy(wh)),
                ("{money}", &money(wh)),
            ];
            let message = match c.estimate {
                Some(_) => fill(w.left_on_on, &keys),
                None => {
                    let watts = w.watts(c.limit.unwrap_or(50.0));
                    let mut k = keys.to_vec();
                    k.push(("{watts}", watts.as_str()));
                    fill(w.left_on_power, &k)
                }
            };
            (title, message)
        }
        Kind::MeterSilent => {
            let (dev, part) = c.device.clone().unwrap_or_default();
            let name = part_name(m, &dev, &part);
            // Since it was last heard: an hour before it counted as silent.
            let quiet = w.time(now - hold.since + device::SILENT);
            (
                w.meter_title.to_owned(),
                fill(w.meter, &[("{name}", &name), ("{time}", &quiet)]),
            )
        }
        Kind::FarAboveUsual => {
            let wh = f.energy_today.unwrap_or_default();
            let today_money = match (f.cost_today, currency) {
                (Some(x), Some(cur)) => format!(", {}", w.money(x, cur)),
                _ => String::new(),
            };
            let percent = w.number(c.value.unwrap_or_default(), 0);
            (
                w.far_title.to_owned(),
                fill(
                    w.far,
                    &[
                        ("{energy}", &w.energy(wh)),
                        ("{money}", &today_money),
                        ("{percent}", &percent),
                    ],
                ),
            )
        }
        Kind::WaterRunning => (
            w.water_title.to_owned(),
            fill(w.water, &[("{time}", &w.time(now - hold.since))]),
        ),
        Kind::CapacityPeak => {
            let quarter = f
                .capacity
                .and_then(|x| x.running)
                .is_some_and(|(a, b, _, _)| b - a < HOUR);
            let keys = [
                ("{projected}", w.kilowatts(c.value.unwrap_or_default())),
                ("{threshold}", w.kilowatts(c.limit.unwrap_or_default())),
            ];
            let keys: Vec<(&str, &str)> = keys.iter().map(|(k, v)| (*k, v.as_str())).collect();
            (
                w.capacity_title.to_owned(),
                fill(
                    if quarter {
                        w.capacity_quarter
                    } else {
                        w.capacity_hour
                    },
                    &keys,
                ),
            )
        }
        Kind::PhaseOverload => {
            let phase = c.cause.to_uppercase();
            let percent = w.number(c.value.unwrap_or_default(), 0);
            (
                fill(w.phase_title, &[("{phase}", &phase)]),
                fill(
                    w.phase,
                    &[("{phase}", &phase), ("{percent}", &percent), ("{time}", &time)],
                ),
            )
        }
        Kind::SolarBelowForecast => {
            let percent = w.number(c.value.unwrap_or_default() * 100.0, 0);
            (
                w.solar_title.to_owned(),
                fill(w.solar, &[("{percent}", &percent)]),
            )
        }
        Kind::PriceAbove => {
            let cur = currency.unwrap_or("EUR");
            let limit = w.price(c.limit.unwrap_or_default(), cur);
            let price = w.price(c.value.unwrap_or_default(), cur);
            let wh = f.energy_today.unwrap_or_default();
            let today_money = match (f.cost_today, currency) {
                (Some(x), Some(cur)) => format!(", {}", w.money(x, cur)),
                _ => String::new(),
            };
            (
                fill(w.price_title, &[("{limit}", &limit)]),
                fill(
                    w.price,
                    &[
                        ("{price}", &price),
                        ("{limit}", &limit),
                        ("{energy}", &w.energy(wh)),
                        ("{money}", &today_money),
                    ],
                ),
            )
        }
    }
}

/// The three answers, in a person's words; "Make it a rule" opens the rule
/// editor with the alert's check (`/energy?rule=<id>`).
fn answers(w: &Said, alert: &str) -> Vec<NotifyAction> {
    let action = |id: &str, label: &str, link: Option<String>| NotifyAction {
        id: id.to_owned(),
        label: label.to_owned(),
        link,
    };
    vec![
        action("look", w.look, None),
        action("normal", w.normal, None),
        action(
            "rule",
            w.rule,
            Some(format!("/energy?rule={}", crate::calendars::kids::enc(alert))),
        ),
    ]
}

/// Closes the notifications of `ids` nobody answered, as `answer`, on
/// every screen of their person.
fn close(core: &Core, ids: &[String], answer: &str) {
    if !ids.is_empty() {
        crate::notifications::close(core, |n| ids.contains(&n.id), answer);
    }
}

/// The next local midnight after `now` in the home's time zone.
fn next_midnight(m: &Model, home: &str, now: i64) -> i64 {
    let tz = m.tz_of(home);
    tz.at_day_time(tz.local_day(now) + 1, 0)
}

/// Looks at a home's alerts with its figures of this minute: an alert whose
/// condition has held for its time fires, once; one whose condition cleared
/// is ready to fire again, its notifications nobody answered closed. How
/// many are active.
pub(crate) async fn evaluate(core: &Arc<Core>, home: &str, f: &Figures, now: i64) -> usize {
    if load(core).await.is_err() {
        return 0;
    }
    let silent = crate::quiet::silences(core, home, now);
    let (fires, cleared) = {
        let m = lock(&core.model);
        // Energy off in it: nothing is looked at (energy/switch.rs).
        if !m.energy.on(home) {
            return 0;
        }
        let Some(energy) = device::of_home(&m, home) else {
            return 0;
        };
        let mut homes = lock(&core.energy_device.alerts.homes);
        let h = homes.entry(home.to_owned()).or_default();
        let conds = conditions(&m, home, h, f, &energy);
        let held: Vec<(String, String)> = conds.iter().map(|c| (c.alert.clone(), c.cause.clone())).collect();
        let mut changed = false;
        // What no longer holds is ready to fire again.
        h.holding.retain(|k, _| held.contains(k));
        let before = h.lasting.looked.len();
        h.lasting.looked.retain(|k| held.contains(k));
        changed |= h.lasting.looked.len() != before;
        let mut cleared = Vec::new();
        h.lasting.open.retain(|o| {
            let keep = held.contains(&(o.alert.clone(), o.cause.clone()));
            if !keep {
                cleared.extend(o.notes.iter().cloned());
            }
            keep
        });
        changed |= !cleared.is_empty();
        let before = h.lasting.quiet.len();
        h.lasting.quiet.retain(|q| q.until > now);
        changed |= h.lasting.quiet.len() != before;
        let before = h.lasting.once.len();
        h.lasting.once.retain(|q| q.until > now);
        changed |= h.lasting.once.len() != before;
        let mut fires = Vec::new();
        for c in conds {
            let key = (c.alert.clone(), c.cause.clone());
            let hold = h.holding.entry(key.clone()).or_insert(Hold {
                since: c.since.unwrap_or(now).min(now),
                last: now,
                wh: 0.0,
            });
            if let Some(w) = c.watts {
                hold.wh += w.max(0.0) * (now - hold.last).max(0) as f64 / HOUR as f64;
            }
            hold.last = now;
            let hold = *hold;
            let open = h
                .lasting
                .open
                .iter()
                .any(|o| o.alert == c.alert && o.cause == c.cause);
            let looked = h.lasting.looked.contains(&key);
            let quiet = h
                .lasting
                .quiet
                .iter()
                .any(|q| q.alert == c.alert && q.cause == c.cause && q.until > now);
            let done = h
                .lasting
                .once
                .iter()
                .any(|q| q.alert == c.alert && q.cause == c.cause && q.until > now);
            if open || looked || quiet || done || now - hold.since < c.hold || c.to.is_empty() {
                continue;
            }
            if let Some(until) = c.once {
                h.lasting.once.push(Quieted {
                    alert: c.alert.clone(),
                    cause: c.cause.clone(),
                    until,
                });
                changed = true;
            }
            let notes =
                c.to.iter()
                    .map(|person| {
                        let w = words(&m.locale_of(person));
                        let (title, message) = say(&m, &w, &c, &hold, f, now);
                        Note {
                            person: person.clone(),
                            title,
                            message,
                            actions: answers(&w, &c.alert),
                        }
                    })
                    .collect();
            fires.push(Fire {
                open: Open {
                    alert: c.alert.clone(),
                    cause: c.cause.clone(),
                    since: now,
                    notes: Vec::new(),
                    to: c.to.clone(),
                    value: c.value,
                    device: c.device.as_ref().map(|x| x.0.clone()),
                    part: c.device.as_ref().map(|x| x.1.clone()),
                },
                notes,
            });
        }
        if changed && fires.is_empty() {
            save_lasting(core, home, &h.lasting);
        }
        (fires, cleared)
    };
    close(core, &cleared, "cleared");
    // Turned off since: nothing fires (energy/switch.rs).
    if !fires.is_empty() && super::switch::on(core, home) {
        let cause = Cause::new(CauseBy::System, CAUSE_ID);
        // Silent during quiet hours, as a rule's notification is.
        let importance = if silent { "low" } else { "normal" };
        let mut opened = Vec::new();
        for fire in fires {
            let mut open = fire.open;
            for n in fire.notes {
                open.notes.push(crate::automation::notify_one(
                    core,
                    home,
                    &n.person,
                    Some(&n.title),
                    &n.message,
                    importance,
                    &n.actions,
                    &cause,
                    now,
                ));
            }
            opened.push(open);
        }
        // Kept open only while energy is on: turned off meanwhile, they close
        // as its open alerts did (`off`), under the model's lock that the
        // switch is turned under.
        let closed: Vec<String> = {
            let m = lock(&core.model);
            let mut homes = lock(&core.energy_device.alerts.homes);
            if m.energy.on(home) {
                let h = homes.entry(home.to_owned()).or_default();
                h.lasting.open.extend(opened);
                save_lasting(core, home, &h.lasting);
                Vec::new()
            } else {
                opened.into_iter().flat_map(|o| o.notes).collect()
            }
        };
        close(core, &closed, "cleared");
    }
    lock(&core.energy_device.alerts.homes)
        .get(home)
        .map_or(0, |h| h.lasting.open.len())
}

/// A notification was answered: one of an alert's answers it. "I'll look"
/// closes every copy for everyone and keeps the alert silent until its
/// condition clears; "That's normal now" closes every copy too and keeps it
/// quiet for that cause (to the next local midnight, or 7 days); "Make it a
/// rule" and a dismissal close only that person's copy, which the caller
/// did. Whether it was one of an alert's.
pub fn answered(core: &Arc<Core>, notification: &str, action: &str) -> bool {
    let now = now_ms();
    let others = {
        let m = lock(&core.model);
        let mut homes = lock(&core.energy_device.alerts.homes);
        let Some((home, h)) = homes.iter_mut().find(|(_, h)| {
            h.lasting
                .open
                .iter()
                .any(|o| o.notes.iter().any(|x| x == notification))
        }) else {
            return false;
        };
        if !matches!(action, "look" | "normal") {
            return true;
        }
        let Some(i) = h
            .lasting
            .open
            .iter()
            .position(|o| o.notes.iter().any(|x| x == notification))
        else {
            return true;
        };
        let o = h.lasting.open.remove(i);
        let key = (o.alert.clone(), o.cause.clone());
        if action == "normal" {
            let quiet = line_of(&o.alert).map_or(Quiet::Week, |(l, _)| l.quiet);
            let until = match quiet {
                Quiet::NextDay => next_midnight(&m, home, now),
                Quiet::Week => now + QUIET_PROTECTIVE,
            };
            h.lasting
                .quiet
                .retain(|q| !(q.alert == key.0 && q.cause == key.1));
            h.lasting.quiet.push(Quieted {
                alert: key.0.clone(),
                cause: key.1.clone(),
                until,
            });
        } else if !h.lasting.looked.contains(&key) {
            h.lasting.looked.push(key);
        }
        save_lasting(core, home, &h.lasting);
        o.notes
            .into_iter()
            .filter(|x| x != notification)
            .collect::<Vec<_>>()
    };
    close(core, &others, action);
    device::touch_now(core);
    true
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/alerts", get(get_alerts))
        .route("/energy/alerts/{id}", put(put_alert).delete(delete_alert))
        .route("/energy/alerts/{id}/mine", put(put_mine))
}

/// The home's Energy device, made if it is not yet, and refused to one who
/// may not see it (a guest: it is in no room).
fn energy_of(core: &Arc<Core>, p: &Principal) -> Result<String, ApiError> {
    if device::of_home(&lock(&core.model), &p.home).is_none() {
        device::ensure(core);
    }
    let m = lock(&core.model);
    let id = device::of_home(&m, &p.home)
        .ok_or_else(|| ApiError::internal("the home's Energy device was not made"))?;
    if p.device_right(&m, &id) < Right::See {
        return Err(ApiError::forbidden(
            "only someone who may see the home's Energy device has its alerts",
        ));
    }
    Ok(id)
}

fn may_configure(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "only someone who may configure the home sets its alerts",
        ))
    }
}

/// The home's alerts as `p` sees them (`EnergyAlerts`).
fn answer(m: &Model, p: &Principal, h: Option<&Home>, energy: &str, has: Has) -> Json {
    let empty = Home::default();
    let h = h.unwrap_or(&empty);
    let configures = may_configure(p).is_ok();
    let mut list: Vec<(String, &'static Line, Watched)> = TABLE
        .iter()
        .filter(|l| l.kind != Kind::LeftOn && has.lists(l.kind))
        .map(|l| (l.word.to_owned(), l, None))
        .collect();
    let mut left: Vec<(String, String, &'static Line, Watched)> = h
        .doc
        .alerts
        .keys()
        .filter_map(|id| {
            let (l, part) = line_of(id).filter(|(l, _)| l.kind == Kind::LeftOn)?;
            // Only to whom its device is named (Decision 27), and administrators.
            let dev = part.as_ref().and_then(|(d, _)| m.devices.get(d));
            if !p.is_admin()
                && !dev.is_some_and(|d| {
                    p.device_right(m, &d.id) >= Right::See && super::rooms::named_to(m, p)(d)
                })
            {
                return None;
            }
            let name = part.as_ref().map(|(d, x)| part_name(m, d, x)).unwrap_or_default();
            Some((name, id.clone(), l, part))
        })
        .collect();
    left.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    list.extend(left.into_iter().map(|(_, id, l, part)| (id, l, part)));
    let alerts: Vec<Json> = list
        .into_iter()
        .map(|(id, line, part)| {
            let s = h.doc.alerts.get(&id).cloned().unwrap_or_default();
            let to = recipients(m, &p.home, line, &s, energy, part.as_ref().map(|x| x.0.as_str()));
            let on = if line.protective { s.on } else { !to.is_empty() };
            let mine = to.contains(&p.person) && (on || !line.protective);
            let mut v = json!({
                "id": id, "kind": line.word, "protective": line.protective, "on": on,
                "limits": s.limits.over(line.limits).json(line.kind),
                "people": s.people, "mine": mine,
            });
            if !line.protective
                && let Some(own) = s.mine.get(&p.person).filter(|x| !x.is_empty())
            {
                v["my_limits"] = own.json(line.kind);
            }
            let quiet = h
                .lasting
                .quiet
                .iter()
                .filter(|q| q.alert == id && (line.protective || q.cause == p.person))
                .map(|q| q.until)
                .max();
            if let Some(q) = quiet {
                v["quiet_until"] = json!(format_rfc3339(q));
            }
            if let Some((d, x)) = part {
                v["device"] = json!(d);
                v["part"] = json!(x);
            }
            if configures {
                v["reaches"] = json!(to);
            }
            v
        })
        .collect();
    let mut open: Vec<&Open> = h
        .lasting
        .open
        .iter()
        .filter(|o| {
            // A nudge only to the person it reached; a protective alert also
            // to someone who may configure the home.
            o.to.contains(&p.person) || (configures && line_of(&o.alert).is_some_and(|(l, _)| l.protective))
        })
        .collect();
    open.sort_by_key(|o| o.since);
    let active: Vec<Json> = open
        .into_iter()
        .map(|o| json!({ "alert": o.alert, "since": format_rfc3339(o.since), "cause": cause_of(m, p, o) }))
        .collect();
    json!({ "device": energy, "alerts": alerts, "active": active })
}

/// What an alert fired for, as `p` may be told (`EnergyAlertCause`): its
/// device part only when it is named to them.
fn cause_of(m: &Model, p: &Principal, o: &Open) -> Json {
    let mut cause = json!({});
    if let (Some(d), Some(x)) = (&o.device, &o.part)
        && p.device_right(m, d) >= Right::See
        && m.devices
            .get(d)
            .is_some_and(|dev| super::rooms::named_to(m, p)(dev))
    {
        cause["device"] = json!(d);
        cause["part"] = json!(x);
    }
    if let Some(v) = o.value {
        cause["value"] = json!(v);
    }
    cause
}

/// The energy alert that takes the headline's sentence for `p`
/// (`EnergyHeadline.alert`): the oldest active one that reached them.
pub(crate) fn headline_alert(core: &Core, p: &Principal) -> Option<Json> {
    let m = lock(&core.model);
    let homes = lock(&core.energy_device.alerts.homes);
    let o = homes
        .get(&p.home)?
        .lasting
        .open
        .iter()
        .filter(|o| o.to.contains(&p.person))
        .min_by_key(|o| o.since)?;
    let (line, _) = line_of(&o.alert)?;
    Some(
        json!({ "alert": o.alert, "kind": line.word, "since": format_rfc3339(o.since), "cause": cause_of(&m, p, o) }),
    )
}

async fn get_alerts(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let energy = energy_of(&core, &p)?;
    load(&core).await?;
    let has = Has::of(&core, &p.home);
    let m = lock(&core.model);
    let homes = lock(&core.energy_device.alerts.homes);
    ok(answer(&m, &p, homes.get(&p.home), &energy, has))
}

/// The settings `PUT /energy/alerts/{id}` takes (`EnergyAlertSettings`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Put {
    on: bool,
    #[serde(default)]
    limits: Option<Limits>,
    #[serde(default)]
    people: Option<Vec<String>>,
}

/// The line of an alert this step has, with a `left_on`'s part.
fn known(id: &str) -> Result<(&'static Line, Watched), ApiError> {
    line_of(id).ok_or_else(|| ApiError::not_found("alert"))
}

/// Whether a part may have a `left_on`: of one of the home's own devices, it
/// measures power, or it has an estimate and measures nothing.
fn may_be_left_on(m: &Model, home: &str, device: &str, part: &str) -> bool {
    m.devices.get(device).is_some_and(|d| {
        d.home == home
            && !matches!(
                d.module.as_str(),
                crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE | device::MODULE
            )
            && d.part(part).is_some()
            && (super::has(d, part, "power_measurement")
                || (super::can_estimate(d, part) && d.parts.get(part).is_some_and(|o| o.estimate.is_some())))
    })
}

async fn put_alert(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<Put>,
) -> R {
    may_configure(&p)?;
    let energy = energy_of(&core, &p)?;
    let (line, part) = known(&id)?;
    if let Some(l) = &b.limits {
        l.check(line.kind, "/limits")?;
    }
    load(&core).await?;
    let _one = core.energy_device.alerts.writing.lock().await;
    let doc = {
        let m = lock(&core.model);
        if let Some((d, x)) = &part
            && !may_be_left_on(&m, &p.home, d, x)
        {
            return Err(ApiError::not_found("device part that draws power"));
        }
        if let Some(list) = &b.people {
            if list.len() > MAX_PEOPLE {
                return Err(ApiError::invalid("/people", "at most 100 people"));
            }
            for (i, x) in list.iter().enumerate() {
                if device::as_person(&m, &p.home, x).is_none() {
                    return Err(ApiError::invalid(
                        format!("/people/{i}"),
                        "not a person of this home",
                    ));
                }
            }
        }
        let homes = lock(&core.energy_device.alerts.homes);
        let mut doc = homes.get(&p.home).map(|h| h.doc.clone()).unwrap_or_default();
        doc.format = FORMAT;
        let lefts = doc.alerts.keys().filter(|k| k.starts_with("left_on:")).count();
        if part.is_some() && !doc.alerts.contains_key(&id) && lefts >= MAX_LEFT_ON {
            return Err(ApiError::invalid(
                "/id",
                "at most 200 alerts of parts left on in a home",
            ));
        }
        let s = doc.alerts.entry(id.clone()).or_default();
        if let Some(l) = b.limits {
            s.limits = l.over(s.limits);
        }
        let mut people = b.people.clone();
        if let Some(list) = &mut people {
            list.sort();
            list.dedup();
        }
        if line.protective {
            s.on = b.on;
            s.people = people;
        } else if !b.on {
            // A nudge turned off for everyone: its list and each person's own.
            s.people = None;
            s.mine.clear();
        } else {
            // A list reaches its people with the home's price.
            if line.kind == Kind::PriceAbove && people.is_some() && s.limits.price.is_none() {
                return Err(ApiError::invalid(
                    "/limits/price",
                    "the price above which it is sent is needed",
                ));
            }
            s.people = people;
        }
        let _ = energy;
        doc
    };
    save_doc(&core, &p.home, &doc).await?;
    lock(&core.energy_device.alerts.homes)
        .entry(p.home.clone())
        .or_default()
        .doc = doc;
    device::touch_now(&core);
    drop(_one);
    get_alerts(State(core), Auth(p)).await
}

async fn delete_alert(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_configure(&p)?;
    energy_of(&core, &p)?;
    let (line, _) = known(&id)?;
    if line.kind != Kind::LeftOn {
        return Err(ApiError::invalid(
            "/id",
            "only an alert of a part left on is removed; turn the others off",
        ));
    }
    load(&core).await?;
    let _one = core.energy_device.alerts.writing.lock().await;
    let doc = {
        let homes = lock(&core.energy_device.alerts.homes);
        let mut doc = homes.get(&p.home).map(|h| h.doc.clone()).unwrap_or_default();
        if doc.alerts.remove(&id).is_none() {
            return no_content();
        }
        doc.format = FORMAT;
        doc
    };
    save_doc(&core, &p.home, &doc).await?;
    {
        let mut homes = lock(&core.energy_device.alerts.homes);
        let h = homes.entry(p.home.clone()).or_default();
        h.doc = doc;
        h.lasting.quiet.retain(|q| q.alert != id);
        save_lasting(&core, &p.home, &h.lasting);
    }
    device::touch_now(&core);
    no_content()
}

/// What `PUT /energy/alerts/{id}/mine` takes (`EnergyAlertMine`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mine {
    on: bool,
    #[serde(default)]
    limits: Option<Limits>,
}

async fn put_mine(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<Mine>,
) -> R {
    energy_of(&core, &p)?;
    let (line, _) = known(&id)?;
    if line.protective {
        return Err(ApiError::invalid(
            "/id",
            "a protective alert reaches the household: someone who may configure the home turns it on",
        ));
    }
    if let Some(l) = &b.limits {
        l.check(line.kind, "/limits")?;
    }
    load(&core).await?;
    let _one = core.energy_device.alerts.writing.lock().await;
    let doc = {
        let homes = lock(&core.energy_device.alerts.homes);
        let mut doc = homes.get(&p.home).map(|h| h.doc.clone()).unwrap_or_default();
        doc.format = FORMAT;
        let s = doc.alerts.entry(id.clone()).or_default();
        if b.on {
            let own = b
                .limits
                .unwrap_or_default()
                .over(s.mine.get(&p.person).copied().unwrap_or_default());
            if line.kind == Kind::PriceAbove && own.over(s.limits).price.is_none() {
                return Err(ApiError::invalid(
                    "/limits/price",
                    "the price above which it is sent is needed",
                ));
            }
            s.mine.insert(p.person.clone(), own);
            if let Some(list) = &mut s.people
                && !list.contains(&p.person)
            {
                list.push(p.person.clone());
                list.sort();
            }
        } else {
            s.mine.remove(&p.person);
            if let Some(list) = &mut s.people {
                list.retain(|x| *x != p.person);
            }
        }
        doc
    };
    save_doc(&core, &p.home, &doc).await?;
    lock(&core.energy_device.alerts.homes)
        .entry(p.home.clone())
        .or_default()
        .doc = doc;
    device::touch_now(&core);
    drop(_one);
    get_alerts(State(core), Auth(p)).await
}
