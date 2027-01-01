//! Live: the home's power now, the topic `energy` of the event connection
//! (docs/contracts/api.md, "Energy", "Live"; architecture.md, "Energy").
//!
//! One state for the core, per home ([`Live`], `Core::energy_live`): each
//! energy part's last power as stored (watts, positive into the part) with
//! when a reading of it last came, each home battery's level, the grid's
//! phases, and each estimated part's power now from its estimate and its
//! state, as `GET /energy` counts estimates. It is kept always: where
//! readings reach the model (`Core::module_readings` calls [`on_readings`])
//! and where a device, a part's energy settings or an estimate changes (the
//! bus's `Topic::Devices`, heard by this module's task). The core reads it
//! with [`snapshot`]; each connection's person gets what they may see, cut
//! from that one state ([`state`]). With a grid part, the power going from
//! each source to each sink now (`flows`, and `home.from`, those ending at
//! the home) comes from one function, [`split_now`]. Each water and gas
//! part keeps its flow and, by the 2-minute rule, its run ([`Medium`]).
//!
//! Timing: a change of a home goes out at once when nothing went out in
//! the second before, else once at the end of that second with everything
//! that came meanwhile ([`SEND_EVERY`]). A role part or a measured device
//! that no reading reached for [`STALE_AFTER`] is stale and keeps its last
//! value; a timer at the first such moment sends that change, and so does
//! one at the next moment the topic's water or gas moves by time alone (a
//! top-level water run's minutes, a run ending, a flow reading 2 minutes
//! old). `today` is
//! worked out again every [`TODAY_EVERY`] while someone holds the topic for
//! the home ([`Hold`]), and at the home's local midnight, from `GET
//! /energy`'s own answer for the home's day, once per home with every part,
//! then cut for each person; from that midnight until the new day's is
//! worked out, `today` is left out. The grid's
//! low-carbon share now goes with `grid` ([`low_carbon::now`]): a reading of
//! any device's `grid_mix`, or a device change, that moves it is a change
//! of every home with a grid part.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::{Query, State};
use homesm_base::Quality;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{format_rfc3339, now_ms};
use serde_json::{Value as Json, json};
use tokio::sync::{Notify, broadcast};
use tokio::time::Instant;

use super::balance::{self, Step};
use super::low_carbon::{self, GRID_MIX};
use super::{can_estimate, colour_share, has, phases, roles, round};
use crate::api::{Auth, Principal};
use crate::core::{Core, lock};
use crate::events::{Event, Topic};
use crate::history::TotalRule;
use crate::model::{DeviceRec, Model, Right, Rights, ValueKey};

/// The topic's name on the event connection.
pub const TOPIC: &str = "energy";
/// A home's changes go out at most once in this.
pub const SEND_EVERY: Duration = Duration::from_secs(1);
/// A part that no reading reached for this long is stale.
pub const STALE_AFTER: Duration = Duration::from_secs(60);
/// `today` is worked out again this often while someone holds the topic.
pub const TODAY_EVERY: Duration = Duration::from_secs(300);
/// The parts drawing the most that `devices` lists.
pub const MAX_DEVICES: usize = 20;
/// The charger parts `chargers` lists.
pub const MAX_CHARGERS: usize = 50;
/// The largest answer of `GET /energy` read for `today`.
const MAX_ANSWER: usize = 16 << 20;

/// The capabilities whose readings can change what the topic carries.
const WATCHED: [&str; 9] = [
    "power_measurement",
    "ev_charger",
    "energy_storage",
    "onoff",
    "level",
    "color",
    "color_temperature",
    "water_meter",
    "gas_meter",
];
/// A pause in water's or gas's flow that keeps a run going, at most
/// (docs/contracts/api.md, "Gas and water", Water running); a flow reading
/// older than this is 0.
pub const PAUSE_MS: i64 = 2 * 60_000;
const MINUTE_MS: i64 = 60_000;

/// A part of a device: its device's id and its own.
type Key = (String, String);

// ------------------------------------------------------------------ roles

/// A part's role in the home, as the live topic counts it (`EnergyRole`'s
/// electricity roles, gas and water).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Grid,
    Solar,
    Battery,
    Charger,
    Consumer,
    Home,
    Gas,
    Water,
}

/// How a part counts: its role, the role its question asks while it waits,
/// its direction and its place in the device tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counting {
    /// Its role; none: it counts nowhere.
    pub role: Option<Role>,
    /// Found, not used: the role its question asks (`grid`, `solar`,
    /// `battery`); it counts nowhere until that is answered.
    pub asked: Option<Role>,
    /// Its power is turned around when read (never in what is stored).
    pub invert: bool,
    /// At the top of the device tree: no parent.
    pub top: bool,
}

impl Counting {
    const NOWHERE: Counting = Counting {
        role: None,
        asked: None,
        invert: false,
        top: true,
    };
}

/// How the live topic counts a part: the one place this module reads a
/// role, its effective role as `GET /energy` counts it (energy/roles.rs,
/// `effective`, with the home's roles set, `set`): set by a person, else
/// by its kind and capabilities; a part whose question waits, a meter's
/// phase, a second meter found and an excluded part count nowhere, the
/// first with the role its question asks. Its direction and its place at
/// the top of the device tree are its settings'.
pub(crate) fn counting(m: &Model, set: &roles::SetRoles, d: &DeviceRec, part: &str) -> Counting {
    let e = roles::effective(m, d, part, set);
    let live = |r: roles::Role| match r {
        roles::Role::Grid => Some(Role::Grid),
        roles::Role::Solar => Some(Role::Solar),
        roles::Role::Battery => Some(Role::Battery),
        roles::Role::Charger => Some(Role::Charger),
        roles::Role::Consumer => Some(Role::Consumer),
        roles::Role::Home => Some(Role::Home),
        roles::Role::Gas => Some(Role::Gas),
        roles::Role::Water => Some(Role::Water),
        roles::Role::Heat => None,
    };
    Counting {
        role: e.role.filter(|_| !e.excluded).and_then(live),
        asked: e.asked.and_then(live),
        invert: e.invert,
        top: e.parent.is_none(),
    }
}

/// Whether a part is a phase of its device's meter: a meter's phase as
/// `GET /energy` judges it (energy/roles.rs, `phase_of`: power alone, a
/// kind nobody declared, beside exactly one part that counts energy). It
/// is never asked and counts nowhere, as its meter counts it, and it is one
/// of the grid's phases when that meter's part is a grid part, numbered by
/// the one rule ([`phases::numbers`]).
fn phase_of(d: &DeviceRec, part: &str) -> bool {
    roles::phase_of(d, part).is_some()
}

/// The value a part's power is read from: its `power_measurement`'s, else
/// an EV charger's charging power.
fn power_value(d: &DeviceRec, part: &str) -> Option<(&'static str, &'static str)> {
    if has(d, part, "power_measurement") {
        Some(("power_measurement", "power"))
    } else if d
        .part_capability(part, "ev_charger")
        .is_some_and(|c| c.values.iter().any(|v| v == "power"))
    {
        Some(("ev_charger", "power"))
    } else {
        None
    }
}

/// A device of the home's own whose parts may count: not a helper, a list
/// or another home's.
fn own_module(d: &DeviceRec) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE
    )
}

/// Whether a change of a device may change what the topic counts: one of
/// its parts measures or counts electricity, gas or water, or has an
/// estimate.
fn relevant(d: &DeviceRec) -> bool {
    own_module(d)
        && d.info.parts.iter().any(|p| {
            [
                "energy_meter",
                "power_measurement",
                "ev_charger",
                "energy_storage",
                "water_meter",
                "gas_meter",
            ]
            .iter()
            .any(|c| has(d, &p.part, c))
                || d.parts.get(&p.part).is_some_and(|o| o.estimate.is_some())
        })
}

// ------------------------------------------------------------------ the state

/// An estimate's figures (`EnergyEstimate`), as `GET /energy` counts them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Estimate {
    watts: f64,
    /// A light with a level or a colour: by its brightness, at its colour.
    by_level: bool,
    off_watts: f64,
}

impl Estimate {
    /// Its power now, from its part's state: its watts when on, at its
    /// level and colour for a light (`colour_share`), its watts when off
    /// otherwise, as an hour on and off counts.
    fn now(&self, m: &Model, device: &str, part: &str) -> f64 {
        let get = |cap: &str, value: &str| {
            m.values
                .get(&(
                    device.to_owned(),
                    part.to_owned(),
                    cap.to_owned(),
                    value.to_owned(),
                ))
                .map(|v| &v.data)
        };
        if get("onoff", "on").and_then(|d| d.as_bool()) != Some(true) {
            return self.off_watts;
        }
        let share = if self.by_level {
            let level = get("level", "level").and_then(|d| d.as_f64()).unwrap_or(100.0);
            (level * colour_share(m, device, part)).clamp(0.0, 100.0) / 100.0
        } else {
            1.0
        };
        self.watts * share
    }
}

/// A water or gas part's readings, for its flow now and its run, by the
/// contract's rules (docs/contracts/api.md, "Gas and water": a part's flow
/// now, water running). Times are the readings' own (ms since 1970).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Medium {
    /// The part has a `flow` value.
    has_flow: bool,
    /// The fastest its volume may rise: the history's limit for a total in
    /// the volume's unit ([`TotalRule`]); none: no limit.
    rule: Option<TotalRule>,
    /// Its last `flow` reading, in L/min (0 for one with no number), and
    /// when it was read.
    flow: Option<(f64, i64)>,
    /// Its last `volume` reading, in L, and when it was read.
    volume: Option<(f64, i64)>,
    /// Its last volume reading's rise over the one before, in L/min: 0 when
    /// that rise is no moment of flow.
    rise: f64,
    /// Its run: its first moment of flow and its last.
    run: Option<(i64, i64)>,
}

impl Medium {
    /// A moment of flow at `t`: within [`PAUSE_MS`] of the run's last it
    /// goes on, else a run starts.
    fn moment(&mut self, t: i64) {
        self.run = match self.run {
            Some((start, last)) if t <= last => Some((start, last)),
            Some((start, last)) if t - last <= PAUSE_MS => Some((start, t)),
            _ => Some((t, t)),
        };
    }

    /// A `flow` reading: a moment of flow above 0. One read before the
    /// reading held is not taken.
    fn flow_read(&mut self, flow: Option<f64>, at: i64) {
        if self.flow.is_some_and(|(_, t)| at < t) {
            return;
        }
        let f = flow.unwrap_or(0.0).max(0.0);
        self.flow = Some((f, at));
        if f > 0.0 {
            self.moment(at);
        }
    }

    /// A `volume` reading: a moment of flow when it rose over the reading
    /// before it, read at most [`PAUSE_MS`] before and no faster than its
    /// limit (`rule`), its rise per minute then its flow; else
    /// none and no flow (a meter that reports less often, one replaced, two
    /// readings a moment apart). One read before the reading held is not
    /// taken.
    fn volume_read(&mut self, volume: Option<f64>, at: i64) {
        let Some(v) = volume else { return };
        if let Some((before, t0)) = self.volume {
            if at < t0 {
                return;
            }
            let (rise, ms) = (v - before, at - t0);
            if ms > 0 {
                let counts = rise > 0.0 && ms <= PAUSE_MS && !self.rule.is_some_and(|r| r.too_fast(rise, ms));
                self.rise = if counts {
                    rise / (ms as f64 / MINUTE_MS as f64)
                } else {
                    0.0
                };
                if counts {
                    self.moment(at);
                }
            }
        }
        self.volume = Some((v, at));
    }

    /// Whether it runs at `now`: its last moment of flow within
    /// [`PAUSE_MS`].
    fn runs(&self, now: i64) -> bool {
        self.run.is_some_and(|(_, last)| now - last <= PAUSE_MS)
    }

    /// When the run going on at `now` began.
    fn since(&self, now: i64) -> Option<i64> {
        self.run.filter(|_| self.runs(now)).map(|(start, _)| start)
    }

    /// Its flow now: its `flow` reading while it is at most [`PAUSE_MS`]
    /// old, else 0; a part with no `flow`, its last volume rise while it
    /// runs, else 0.
    fn flow_now(&self, now: i64) -> f64 {
        if self.has_flow {
            self.flow
                .filter(|(_, at)| now - at <= PAUSE_MS)
                .map_or(0.0, |(f, _)| f)
        } else if self.runs(now) {
            self.rise
        } else {
            0.0
        }
    }

    /// The moment after `now` its flow now turns 0 by time alone: its `flow`
    /// reading above 0 turning [`PAUSE_MS`] old, for a part with a `flow`.
    fn flow_ends(&self, now: i64) -> Option<i64> {
        self.flow
            .filter(|(f, at)| self.has_flow && *f > 0.0 && now - at <= PAUSE_MS)
            .map(|(_, at)| at + PAUSE_MS + 1)
    }
}

/// One part as the topic holds it.
#[derive(Debug, Clone)]
struct Part {
    counting: Counting,
    /// For a phase of the grid: its number.
    phase: Option<u8>,
    /// The value its power is read from; none for a part that does not
    /// measure power.
    power_of: Option<(&'static str, &'static str)>,
    /// Its power as stored, in watts, and when it was read (ms since 1970).
    power: Option<(f64, i64)>,
    /// When a reading of its power last reached the core; none since it
    /// started.
    heard: Option<Instant>,
    /// No reading of its power reached the core for [`STALE_AFTER`].
    stale: bool,
    estimate: Option<Estimate>,
    /// Its estimated power now.
    estimated: Option<f64>,
    /// A battery's level, in %.
    level: Option<f64>,
    /// A battery's capacity, in Wh ([`capacity_of`]).
    capacity: Option<f64>,
    voltage: Option<f64>,
    current: Option<f64>,
    /// A water or gas part's flow and run.
    medium: Option<Medium>,
    /// The part above it in the device tree, as `GET /energy` takes it.
    parent: Option<Key>,
}

/// What of a part the topic shows: two equal looks send nothing.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    counting: Counting,
    phase: Option<u8>,
    w: Option<f64>,
    stale: bool,
    level: Option<f64>,
    capacity: Option<f64>,
    voltage: Option<f64>,
    current: Option<f64>,
    /// A top-level water or gas part's flow now and water's run's start, at
    /// the moment looked at, as the topic gives them: a reading that
    /// changes neither, or a sub-meter's, sends nothing.
    medium: Option<(f64, Option<i64>)>,
}

/// A battery part's capacity, in Wh, by which the batteries' level is
/// weighted, as `GET /energy` takes it: the one a person typed
/// (`PartEnergy.capacity_wh`), else its device's
/// (`energy_storage.capacity`, `reported`).
fn capacity_of(m: &Model, device: &str, part: &str, reported: Option<f64>) -> Option<f64> {
    let positive = |c: &f64| c.is_finite() && *c > 0.0;
    roles::stored(m, device, part)
        .and_then(|e| e.capacity_wh)
        .filter(positive)
        .or(reported.filter(positive))
}

impl Part {
    /// Its power now as read: measured, turned around when it is inverted,
    /// or estimated.
    fn w(&self) -> Option<f64> {
        self.estimated
            .or_else(|| self.power.map(|(w, _)| if self.counting.invert { -w } else { w }))
    }

    /// Whether its silence shows: a measured part that counts.
    fn tracked(&self) -> bool {
        self.power_of.is_some() && self.estimate.is_none() && self.counting.role.is_some()
    }

    fn look(&self, wall: i64) -> Look {
        let shown = self.counting.role.is_some() || self.phase.is_some();
        Look {
            counting: self.counting,
            phase: self.phase,
            w: self.w().filter(|_| shown),
            stale: self.stale && self.tracked(),
            level: self.level.filter(|_| shown),
            capacity: self.capacity.filter(|_| shown),
            voltage: self.voltage.filter(|_| self.phase.is_some()),
            current: self.current.filter(|_| self.phase.is_some()),
            medium: self.medium.as_ref().filter(|_| self.counting.top).and_then(|x| {
                let flow = round(x.flow_now(wall), 3);
                match self.counting.role {
                    Some(Role::Water) => Some((flow, x.since(wall))),
                    Some(Role::Gas) => Some((flow, None)),
                    _ => None,
                }
            }),
        }
    }

    /// The part `part` of `d` as the model has it now. `old` is what the
    /// topic held of it: when it was last heard stays; a part new to the
    /// topic was heard when its power was read, if that is less than
    /// [`STALE_AFTER`] ago and fresh.
    fn read(
        m: &Model,
        d: &DeviceRec,
        part: &str,
        counting: Counting,
        phase: Option<u8>,
        old: Option<&Part>,
    ) -> Part {
        let now = Instant::now();
        let wall = now_ms();
        let get = |cap: &str, value: &str| {
            m.values
                .get(&(d.id.clone(), part.to_owned(), cap.to_owned(), value.to_owned()))
        };
        let power_of = power_value(d, part);
        let read = power_of.and_then(|(c, v)| get(c, v));
        let power = read.and_then(|v| v.data.as_f64().map(|w| (w, v.at)));
        let heard = match old {
            Some(o) => o.heard,
            None => read
                .filter(|v| v.quality == Quality::Fresh && v.data.as_f64().is_some())
                .and_then(|v| {
                    let age = Duration::from_millis(u64::try_from(wall - v.at).ok()?);
                    (age < STALE_AFTER).then(|| now.checked_sub(age)).flatten()
                }),
        };
        let estimate = (can_estimate(d, part) && power_of.is_none())
            .then(|| d.parts.get(part).and_then(|o| o.estimate))
            .flatten()
            .map(|e| Estimate {
                watts: e.watts,
                by_level: d.part_kind(part) == "light" && (has(d, part, "level") || has(d, part, "color")),
                off_watts: e.off_watts.unwrap_or(0.0),
            });
        let number = |cap: &str, value: &str| get(cap, value).and_then(|v| v.data.as_f64());
        // A water or gas part: what the topic held of it, else its readings
        // as the model has them (a run starts with its next moment of flow).
        let medium = ["water_meter", "gas_meter"]
            .into_iter()
            .find(|c| has(d, part, c))
            .map(|c| match old.and_then(|o| o.medium.clone()) {
                Some(x) => x,
                None => {
                    let read = |value: &str| get(c, value).filter(|v| v.quality != Quality::Unavailable);
                    Medium {
                        has_flow: d
                            .part_capability(part, c)
                            .is_some_and(|x| x.values.iter().any(|v| v == "flow")),
                        // The rule the history judges the volume by: a smart
                        // plug's and the whole home's limits are of watt-hours.
                        rule: Catalogue::get()
                            .capability(c)
                            .and_then(|x| x.value("volume"))
                            .map(|v| TotalRule::of(v.unit.as_deref(), false, false)),
                        flow: read("flow").map(|v| (v.data.as_f64().unwrap_or(0.0).max(0.0), v.at)),
                        volume: read("volume").and_then(|v| v.data.as_f64().map(|x| (x, v.at))),
                        ..Medium::default()
                    }
                }
            });
        let mut p = Part {
            counting,
            phase,
            power_of,
            power,
            heard,
            stale: false,
            estimate,
            estimated: estimate.map(|e| e.now(m, &d.id, part)),
            level: number("energy_storage", "level"),
            capacity: capacity_of(m, &d.id, part, number("energy_storage", "capacity")),
            voltage: number("power_measurement", "voltage"),
            current: number("power_measurement", "current"),
            medium,
            parent: None,
        };
        p.stale = p.heard.is_none_or(|t| now >= t + STALE_AFTER);
        p
    }
}

/// `today`'s figures, as `GET /energy` gave them for the home's day so
/// far, with every part.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Today {
    pub drawn_wh: Option<f64>,
    pub returned_wh: Option<f64>,
    pub produced_wh: Option<f64>,
    pub charged_wh: Option<f64>,
    pub discharged_wh: Option<f64>,
    pub home_wh: Option<f64>,
    pub cost: Option<f64>,
    pub currency: Option<String>,
    /// When they were worked out (ms since 1970).
    pub at: i64,
}

impl Today {
    /// Of an answer of `GET /energy`.
    fn of(v: &Json, at: i64) -> Today {
        Today {
            drawn_wh: v["grid"]["drawn_wh"].as_f64(),
            returned_wh: v["grid"]["returned_wh"].as_f64(),
            // What the sun produced and the batteries moved: `GET /energy`
            // gives them with the balance's solar and battery figures.
            produced_wh: None,
            charged_wh: None,
            discharged_wh: None,
            home_wh: v["home"]["wh"].as_f64(),
            cost: v["cost"].as_f64(),
            currency: v["currency"].as_str().map(str::to_owned),
            at,
        }
    }
}

/// One home's state and its timing.
#[derive(Debug, Default)]
struct Home {
    parts: BTreeMap<Key, Part>,
    /// When a change last went out.
    last_send: Option<Instant>,
    /// A change waits for the end of the second since the last went out.
    due: bool,
    /// The first moment a part may turn stale.
    next_stale: Option<Instant>,
    /// The next moment a water or gas part's figures move by time alone.
    next_medium: Option<Instant>,
    /// The connections that hold the topic for this home.
    holders: usize,
    today: Option<Today>,
    /// The home's local midnight that ends `today`'s day (ms since 1970):
    /// from then `today` is left out until the new day's is worked out.
    today_until: Option<i64>,
    /// When `today` is worked out next, while someone holds the topic: at
    /// the latest at the midnight that ends its day.
    today_next: Option<Instant>,
    today_running: bool,
    /// How many times `today` was worked out.
    today_runs: u64,
    /// The grid's low-carbon share now as this home last took it
    /// ([`low_carbon::now`]).
    low_carbon: Json,
    /// The main fuse's current on each phase, once set: each phase's load.
    amps: Option<u32>,
    /// The questions waiting, every kind (`replaced` included), each by a
    /// part of its device, as `GET /energy/roles` lists them.
    asked: Vec<Key>,
}

/// The questions waiting in a home, each by its device and first part.
fn asked_of(m: &Model, home: &str) -> Vec<Key> {
    roles::questions(m, home)
        .into_iter()
        .map(|q| {
            let part = q.parts.first().cloned().unwrap_or_default();
            (q.device, part)
        })
        .collect()
}

/// The first moment a part that is not stale may turn stale.
fn first_stale(parts: &BTreeMap<Key, Part>) -> Option<Instant> {
    parts
        .values()
        .filter(|p| p.tracked() && !p.stale)
        .filter_map(|p| p.heard.map(|t| t + STALE_AFTER))
        .min()
}

impl Home {
    fn new(live: &Live, m: &Model, home: &str) -> Home {
        let parts = build(live, m, home, &BTreeMap::new());
        let mut h = Home {
            next_stale: first_stale(&parts),
            parts,
            low_carbon: low_carbon::now(m),
            amps: m.main_fuses.get(home).map(|f| f.amps),
            asked: asked_of(m, home),
            ..Home::default()
        };
        h.medium_timer(live.wall());
        h
    }

    /// Built again from the model; whether what it shows changed.
    fn rebuild(&mut self, live: &Live, m: &Model, home: &str) -> bool {
        let wall = live.wall();
        let parts = build(live, m, home, &self.parts);
        let amps = m.main_fuses.get(home).map(|f| f.amps);
        let asked = asked_of(m, home);
        let changed =
            looks(&parts, wall) != looks(&self.parts, wall) || amps != self.amps || asked != self.asked;
        self.parts = parts;
        self.amps = amps;
        self.asked = asked;
        self.next_stale = first_stale(&self.parts);
        self.medium_timer(wall);
        changed
    }

    /// The grid's low-carbon share now, `share`: whether it moved what the
    /// topic shows, as it does with a grid part.
    fn took_share(&mut self, share: &Json) -> bool {
        if self.low_carbon == *share {
            return false;
        }
        self.low_carbon = share.clone();
        self.parts.values().any(|p| p.counting.role == Some(Role::Grid))
    }

    /// Sets the timer at the next moment, after the wall clock's `wall`, the
    /// topic's water or gas moves by time alone, of the top-level parts (the
    /// ones it adds): a water run's next whole minute (`minutes`, for whoever
    /// may see it, and the earliest for the home) and its end, a gas run's
    /// end while its flow now is its volume's rise, and a flow reading above
    /// 0 turning [`PAUSE_MS`] old. A sub-meter's figures, and a gas run's end
    /// otherwise, move nothing the topic gives.
    fn medium_timer(&mut self, wall: i64) {
        let mut next: Vec<i64> = Vec::new();
        for p in self.parts.values().filter(|p| p.counting.top) {
            let (Some(role @ (Role::Water | Role::Gas)), Some(x)) = (p.counting.role, p.medium.as_ref())
            else {
                continue;
            };
            next.extend(x.flow_ends(wall));
            if let Some((start, last)) = x.run.filter(|_| x.runs(wall)) {
                let water = role == Role::Water;
                if water || (!x.has_flow && x.rise > 0.0) {
                    next.push(last + PAUSE_MS + 1);
                }
                if water {
                    next.push(start + ((wall - start).div_euclid(MINUTE_MS).max(0) + 1) * MINUTE_MS);
                }
            }
        }
        self.next_medium = next
            .into_iter()
            .min()
            .map(|t| Instant::now() + Duration::from_millis(u64::try_from(t - wall).unwrap_or(0)));
    }

    /// The parts silent for [`STALE_AFTER`] at `now` turn stale; whether one
    /// did.
    fn turn_stale(&mut self, now: Instant) -> bool {
        let mut any = false;
        for p in self.parts.values_mut() {
            if !p.stale && p.heard.is_none_or(|t| now >= t + STALE_AFTER) {
                p.stale = true;
                any |= p.tracked();
            }
        }
        self.next_stale = first_stale(&self.parts);
        any
    }

    /// A reported value `k`, as the model has it now, at the wall clock's
    /// `wall`: whether what the topic shows changed.
    fn heard(&mut self, m: &Model, k: &ValueKey, now: Instant, wall: i64) -> bool {
        let Some(p) = self.parts.get_mut(&(k.0.clone(), k.1.clone())) else {
            return false;
        };
        let before = p.look(wall);
        let v = m.values.get(k);
        let number = v.and_then(|v| v.data.as_f64());
        match (k.2.as_str(), k.3.as_str()) {
            (c, x) if p.power_of == Some((c, x)) => {
                p.power = v.and_then(|v| v.data.as_f64().map(|w| (w, v.at)));
                if v.is_some_and(|v| v.quality != Quality::Unavailable) && number.is_some() {
                    p.heard = Some(now);
                    p.stale = false;
                    if p.tracked() {
                        let t = now + STALE_AFTER;
                        self.next_stale = Some(self.next_stale.map_or(t, |x| x.min(t)));
                    }
                }
            }
            ("power_measurement", "voltage") => p.voltage = number,
            ("power_measurement", "current") => p.current = number,
            ("energy_storage", "level") => p.level = number,
            ("energy_storage", "capacity") => {
                p.capacity = capacity_of(m, &k.0, &k.1, number);
            }
            ("water_meter" | "gas_meter", x) if p.medium.is_some() => {
                let at = v.filter(|v| v.quality != Quality::Unavailable).map(|v| v.at);
                if let (Some(medium), Some(at)) = (p.medium.as_mut(), at) {
                    match x {
                        "flow" => medium.flow_read(number, at),
                        "volume" => medium.volume_read(number, at),
                        _ => {}
                    }
                }
            }
            ("onoff", "on") | ("level", "level") | ("color", "color") | ("color_temperature", "kelvin") => {
                if let Some(e) = p.estimate {
                    p.estimated = Some(e.now(m, &k.0, &k.1));
                }
            }
            _ => {}
        }
        let changed = p.look(wall) != before;
        if k.2 == "water_meter" || k.2 == "gas_meter" {
            self.medium_timer(wall);
        }
        changed
    }

    /// Something it shows changed at `now`: true when it goes out at once,
    /// else it goes at the end of the second since the last one went.
    fn changed(&mut self, now: Instant) -> bool {
        match self.last_send {
            Some(t) if now < t + SEND_EVERY => {
                self.due = true;
                false
            }
            _ => {
                self.last_send = Some(now);
                self.due = false;
                true
            }
        }
    }

    /// When something of it is due next: a part turning stale, a water or
    /// gas part's figures moving, a change waiting, `today`.
    fn next(&self) -> Option<Instant> {
        let send = self.due.then(|| self.last_send.map(|t| t + SEND_EVERY)).flatten();
        let today = (self.holders > 0 && !self.today_running)
            .then_some(self.today_next)
            .flatten();
        [self.next_stale, self.next_medium, send, today]
            .into_iter()
            .flatten()
            .min()
    }
}

fn looks(parts: &BTreeMap<Key, Part>, wall: i64) -> Vec<(&Key, Look)> {
    parts.iter().map(|(k, p)| (k, p.look(wall))).collect()
}

/// The energy parts of `home` as the model has them now, keeping when each
/// was heard from `old`.
fn build(live: &Live, m: &Model, home: &str, old: &BTreeMap<Key, Part>) -> BTreeMap<Key, Part> {
    let devices: Vec<&DeviceRec> = m
        .devices
        .values()
        .filter(|d| d.home == home && own_module(d))
        .collect();
    // The home's roles set, once for the build.
    let set = roles::SetRoles::of(m, home);
    let mut out = BTreeMap::new();
    let (mut phase_parts, mut grid_parts) = (Vec::new(), Vec::new());
    for d in devices {
        // A grid part's device: its phases go that part's way.
        let grid = d
            .info
            .parts
            .iter()
            .map(|p| live.counting(m, &set, d, &p.part))
            .find(|c| c.role == Some(Role::Grid));
        for (place, p) in d.info.parts.iter().enumerate() {
            let id = p.part.as_str();
            let (phase, counting) = match (phase_of(d, id), grid) {
                (true, Some(g)) => (
                    true,
                    Counting {
                        invert: g.invert,
                        ..Counting::NOWHERE
                    },
                ),
                (true, None) => continue,
                (false, _) => (false, live.counting(m, &set, d, id)),
            };
            if !phase && counting.role.is_none() && counting.asked.is_none() {
                continue;
            }
            let key = (d.id.clone(), id.to_owned());
            let source = phases::Source {
                added: d.added,
                device: d.id.clone(),
                place,
                part: id.to_owned(),
            };
            if phase {
                phase_parts.push((key.clone(), source));
            } else if counting.role == Some(Role::Grid) {
                grid_parts.push((key.clone(), source));
            }
            let mut part = Part::read(m, d, id, counting, None, old.get(&key));
            part.parent = (!phase)
                .then(|| roles::effective(m, d, id, &set).parent)
                .flatten()
                .map(|r| (r.device, r.part));
            out.insert(key, part);
        }
    }
    // The grid's phases: its meters' phase parts; with none, the grid parts
    // themselves when there are two or three, or the one on a one-phase
    // fuse.
    let one_phase = m.main_fuses.get(home).is_some_and(|f| f.phases == 1);
    let sources = match (phase_parts.is_empty(), grid_parts.len()) {
        (false, _) => phase_parts,
        (true, 2 | 3) => grid_parts,
        (true, 1) if one_phase => grid_parts,
        _ => Vec::new(),
    };
    let list: Vec<phases::Source> = sources.iter().map(|(_, s)| s.clone()).collect();
    for ((key, _), n) in sources.iter().zip(phases::numbers(&list)) {
        if let Some(p) = out.get_mut(key) {
            p.phase = n;
        }
    }
    out
}

// ------------------------------------------------------------------ the store

/// How a home's `today` is worked out: [`today_of`], or a test's own.
type Work = fn(Arc<Core>, String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>>;

/// The live state of every home the core has heard of, and its task's wake.
#[derive(Default)]
pub struct Live {
    homes: Mutex<HashMap<String, Home>>,
    /// Wakes the task: a change waits, a timer moved earlier.
    wake: Notify,
    started: AtomicBool,
    #[cfg(test)]
    test: Mutex<TestSeams>,
}

/// What a test sets in place of the model's roles, of `GET /energy` and of
/// the wall clock.
#[cfg(test)]
#[derive(Default)]
struct TestSeams {
    roles: HashMap<Key, Counting>,
    work: Option<Work>,
    /// The wall clock: this time (ms since 1970) at this instant, moving
    /// with the runtime's clock.
    wall: Option<(i64, Instant)>,
}

impl Live {
    fn homes(&self) -> MutexGuard<'_, HashMap<String, Home>> {
        lock(&self.homes)
    }

    /// How a part counts ([`counting`]; a test's role in its place).
    fn counting(&self, m: &Model, set: &roles::SetRoles, d: &DeviceRec, part: &str) -> Counting {
        #[cfg(test)]
        if let Some(c) = lock(&self.test).roles.get(&(d.id.clone(), part.to_owned())) {
            return *c;
        }
        counting(m, set, d, part)
    }

    /// The wall clock (ms since 1970), which water's and gas's rules read
    /// beside their readings' own times; a test's in its place.
    fn wall(&self) -> i64 {
        #[cfg(test)]
        if let Some((at, then)) = lock(&self.test).wall {
            return at
                + i64::try_from(Instant::now().saturating_duration_since(then).as_millis()).unwrap_or(0);
        }
        now_ms()
    }

    /// A test's wall clock: `at` now, moving with the runtime's clock.
    #[cfg(test)]
    pub(crate) fn test_wall(&self, at: i64) {
        lock(&self.test).wall = Some((at, Instant::now()));
    }

    fn work(&self) -> Work {
        #[cfg(test)]
        if let Some(w) = lock(&self.test).work {
            return w;
        }
        today_of
    }

    /// When the task looks next.
    fn next(&self) -> Option<Instant> {
        self.homes().values().filter_map(Home::next).min()
    }

    /// A test's role for a part, in place of [`counting`]'s.
    #[cfg(test)]
    pub(crate) fn test_role(&self, device: &str, part: &str, c: Counting) {
        lock(&self.test).roles.insert((device.into(), part.into()), c);
    }

    /// A test's way to work out `today`, in place of `GET /energy`.
    #[cfg(test)]
    pub(crate) fn test_work(&self, w: Work) {
        lock(&self.test).work = Some(w);
    }

    /// How many times a home's `today` was worked out.
    #[cfg(test)]
    pub(crate) fn today_runs(&self, home: &str) -> u64 {
        self.homes().get(home).map_or(0, |h| h.today_runs)
    }

    /// Whether the task runs.
    #[cfg(test)]
    pub(crate) fn running(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    /// Whether the state holds a home.
    #[cfg(test)]
    pub(crate) fn knows(&self, home: &str) -> bool {
        self.homes().contains_key(home)
    }
}

/// A home's state, built from the model the first time it is asked for.
fn home_in<'a>(
    live: &Live,
    homes: &'a mut HashMap<String, Home>,
    m: &Model,
    home: &str,
) -> (&'a mut Home, bool) {
    let fresh = !homes.contains_key(home);
    let h = homes
        .entry(home.to_owned())
        .or_insert_with(|| Home::new(live, m, home));
    (h, fresh)
}

/// Starts the task that keeps the state (energy's start and a home's
/// switch turned on call it; it starts once, and only while a home has
/// energy on, energy/switch.rs): it hears device changes on the bus, turns
/// parts stale, sends the changes that waited and works out `today`. With
/// no home on it ends.
pub fn start(core: &Arc<Core>) {
    if !super::switch::any(core) || core.energy_live.started.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        core.energy_live.started.store(false, Ordering::SeqCst);
        return;
    };
    // Heard from now: a device that changes before the task first runs is
    // not missed.
    let rx = core.bus.subscribe();
    rt.spawn(run(core.clone(), rx));
}

async fn run(core: Arc<Core>, mut rx: broadcast::Receiver<Arc<Event>>) {
    let stopped = core.stop.notified();
    tokio::pin!(stopped);
    loop {
        if !super::switch::any(&core) {
            core.energy_live.started.store(false, Ordering::SeqCst);
            // Turned on meanwhile: this task goes on.
            if !super::switch::any(&core) || core.energy_live.started.swap(true, Ordering::SeqCst) {
                return;
            }
        }
        let next = core.energy_live.next();
        let wake = core.energy_live.wake.notified();
        let due = tokio::select! {
            _ = &mut stopped => return,
            _ = wake => true,
            _ = async {
                match next {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            } => true,
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    match &ev.topic {
                        Topic::Devices { devices } => {
                            for device in devices {
                                devices_changed(&core, Some(device));
                                // What the Energy device's figures and the
                                // forecasts read (energy/device.rs, forecast.rs).
                                super::device::touch_device(&core, device);
                            }
                            super::forecast::wake(&core);
                        }
                        // A home removed from the installation (installation.rs,
                        // `remove_empty`): the home's own place gone.
                        Topic::Places { home } if ev.data[0]["id"] == json!(home) && ev.data[0]["removed"] == true => {
                            home_removed(&core, home)
                        }
                        // A place, a tariff, a time zone: every home's
                        // figures are worked out again.
                        Topic::Places { .. } | Topic::System => super::device::touch_all(&core),
                        _ => {}
                    }
                    false
                }
                // Fell behind: every home is built again.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    devices_changed(&core, None);
                    super::device::touch_all(&core);
                    super::forecast::wake(&core);
                    false
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
        };
        if due {
            tick(&core);
        }
    }
}

/// Energy turned off in `home`: its state goes; the task ends by itself
/// when no home has energy on.
pub(crate) fn forget(core: &Arc<Core>, home: &str) {
    core.energy_live.homes().remove(home);
    core.energy_live.wake.notify_one();
}

/// A home was removed: its state goes, once the model holds none of it.
fn home_removed(core: &Arc<Core>, home: &str) {
    let m = lock(&core.model);
    if !m.places.contains_key(home) {
        core.energy_live.homes().remove(home);
    }
}

/// What is due now: parts turning stale, changes that waited, `today`, and
/// at a home's local midnight `today`'s day passing.
fn tick(core: &Arc<Core>) {
    let (mut send, mut work) = (Vec::new(), Vec::new());
    {
        // The homes' time zones: the model first, as everywhere.
        let m = lock(&core.model);
        let mut homes = core.energy_live.homes();
        // Read with the state held: a send is never stamped before one that
        // went ahead of it.
        let now = Instant::now();
        let wall = core.energy_live.wall();
        for (id, h) in homes.iter_mut() {
            if h.next_stale.is_some_and(|t| t <= now) && h.turn_stale(now) && h.changed(now) {
                send.push(id.clone());
            }
            // The topic's water or gas moved by time alone.
            if h.next_medium.is_some_and(|t| t <= now) {
                h.medium_timer(wall);
                if h.changed(now) {
                    send.push(id.clone());
                }
            }
            if h.due && h.last_send.is_some_and(|t| t + SEND_EVERY <= now) {
                h.due = false;
                h.last_send = Some(now);
                send.push(id.clone());
            }
            // Its day passed: left out from now.
            if h.today_until.is_some_and(|u| u <= wall) {
                h.today_until = None;
                if h.today.take().is_some() && h.changed(now) {
                    send.push(id.clone());
                }
            }
            if h.holders > 0 && !h.today_running && h.today_next.is_some_and(|t| t <= now) {
                h.today_running = true;
                let tz = m.tz_of(id);
                let until = super::periods::midnight(tz, tz.local_day(wall) + 1);
                work.push((id.clone(), until));
            }
        }
    }
    send.dedup();
    for home in send {
        core.bus.send(Topic::Energy { home }, Json::Null);
    }
    for (home, until) in work {
        let core = core.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let today = (core.energy_live.work())(core.clone(), home.clone()).await;
            worked_out(&core, &home, started, until, today);
        });
    }
}

/// `today` of a home was worked out, by a run begun at `started` on the day
/// that ends at the home's local midnight `until` (ms since 1970): kept
/// while someone holds the topic, and worked out again [`TODAY_EVERY`]
/// after the run began or at that midnight, whichever comes first. A day
/// that passed while it was worked out is left out and worked out again at
/// once.
fn worked_out(core: &Arc<Core>, home: &str, started: Instant, until: i64, today: Option<Today>) {
    let live = &core.energy_live;
    let send = {
        let mut homes = live.homes();
        let Some(h) = homes.get_mut(home) else { return };
        h.today_running = false;
        h.today_runs += 1;
        if h.holders == 0 {
            h.today = None;
            h.today_until = None;
            h.today_next = None;
            false
        } else {
            let (now, wall) = (Instant::now(), live.wall());
            if today.is_some() {
                h.today = today;
                h.today_until = Some(until);
            }
            let next = started + TODAY_EVERY;
            h.today_next = Some(match h.today_until {
                Some(u) if u <= wall => {
                    h.today = None;
                    h.today_until = None;
                    now
                }
                Some(u) => next.min(now + Duration::from_millis(u64::try_from(u - wall).unwrap_or(0))),
                None => next,
            });
            h.changed(now)
        }
    };
    if send {
        core.bus.send(Topic::Energy { home: home.into() }, Json::Null);
    }
    core.energy_live.wake.notify_one();
}

/// `today` of a home: `GET /energy`'s own answer for the home's day so far,
/// asked with every part (as an administrator of the home), so the figures
/// are the Energy page's.
pub fn today_of(core: Arc<Core>, home: String) -> Pin<Box<dyn Future<Output = Option<Today>> + Send>> {
    Box::pin(async move {
        let building = lock(&core.model).building.on;
        let p = Principal {
            person: String::new(),
            rights: Rights::administrator(),
            read_all: true,
            token: String::new(),
            kind: "core".into(),
            home,
            installation: Right::None,
            building,
        };
        let q: super::EnergyQuery = serde_json::from_value(json!({ "period": "day" })).ok()?;
        let r = super::energy(State(core), Auth(p), Query(q)).await.ok()?;
        let body = axum::body::to_bytes(r.into_body(), MAX_ANSWER).await.ok()?;
        let v: Json = serde_json::from_slice(&body).ok()?;
        Some(Today::of(&v, now_ms()))
    })
}

/// Readings reached the model (`Core::module_readings`, the values `keys`
/// reported): the parts they are of take them, a share of the grid's mix
/// (any device's: the share is the grid's) goes to every home, and a home
/// whose topic changed sends it.
pub fn on_readings(core: &Arc<Core>, keys: &[ValueKey]) {
    let mix = keys.iter().any(|k| k.2 == GRID_MIX);
    if !mix && !keys.iter().any(|k| WATCHED.contains(&k.2.as_str())) {
        return;
    }
    start(core);
    let (mut send, mut wake) = (Vec::new(), false);
    {
        let m = lock(&core.model);
        let live = &core.energy_live;
        let mut homes = live.homes();
        let now = Instant::now();
        let mut changed: BTreeMap<String, bool> = BTreeMap::new();
        for k in keys.iter().filter(|k| WATCHED.contains(&k.2.as_str())) {
            // A home with energy off keeps no state (energy/switch.rs).
            let Some(home) = m.device_home(&k.0).filter(|h| m.energy.on(h)) else {
                continue;
            };
            let (h, fresh) = home_in(live, &mut homes, &m, home);
            let (earliest, medium) = (h.next_stale, h.next_medium);
            let moved = h.heard(&m, k, now, live.wall());
            // A timer that moved earlier, or a home new to the task.
            wake |= fresh || h.next_stale != earliest || h.next_medium != medium;
            *changed.entry(home.to_owned()).or_default() |= moved || fresh;
        }
        if mix {
            let share = low_carbon::now(&m);
            for (id, h) in homes.iter_mut() {
                if h.took_share(&share) {
                    changed.insert(id.clone(), true);
                }
            }
        }
        for (home, moved) in changed {
            let Some(h) = homes.get_mut(&home).filter(|_| moved) else {
                continue;
            };
            if h.changed(now) {
                send.push(home);
            } else {
                wake = true;
            }
        }
    }
    for home in send {
        core.bus.send(Topic::Energy { home }, Json::Null);
    }
    if wake {
        core.energy_live.wake.notify_one();
    }
}

/// A device changed (`Topic::Devices`), or, with none, maybe any: each home
/// it is in, or was in, is built again from the model, and every home takes
/// the grid's low-carbon share now (its device may have gone).
fn devices_changed(core: &Arc<Core>, device: Option<&str>) {
    let mut send = Vec::new();
    {
        let m = lock(&core.model);
        let live = &core.energy_live;
        let mut homes = live.homes();
        let now = Instant::now();
        let share = low_carbon::now(&m);
        let current = device.and_then(|d| m.devices.get(d)).filter(|d| relevant(d));
        for (id, h) in homes.iter_mut() {
            let touched = match device {
                None => true,
                Some(d) => {
                    current.is_some_and(|x| x.home == *id)
                        || h.parts
                            .range((d.to_owned(), String::new())..)
                            .next()
                            .is_some_and(|(k, _)| k.0 == d)
                }
            };
            let rebuilt = touched && h.rebuild(live, &m, id);
            if (h.took_share(&share) || rebuilt) && h.changed(now) {
                send.push(id.clone());
            }
        }
    }
    for home in send {
        core.bus.send(Topic::Energy { home }, Json::Null);
    }
    core.energy_live.wake.notify_one();
}

/// A home's energy settings changed (its main fuse): every home's state
/// built again, the phases' load with it.
pub(crate) fn settings_changed(core: &Arc<Core>) {
    devices_changed(core, None);
}

/// The topic held for a home by one connection, while it is held: `today`
/// is worked out only while a home has one.
pub struct Hold {
    core: Arc<Core>,
    home: String,
}

/// Holds the topic for `home`: the first holder has `today` worked out at
/// once, and again every [`TODAY_EVERY`] and at the home's local midnight.
pub fn hold(core: &Arc<Core>, home: &str) -> Hold {
    start(core);
    {
        let m = lock(&core.model);
        let live = &core.energy_live;
        let mut homes = live.homes();
        let (h, _) = home_in(live, &mut homes, &m, home);
        h.holders += 1;
        if h.holders == 1 {
            h.today_next = Some(Instant::now());
        }
    }
    core.energy_live.wake.notify_one();
    Hold {
        core: core.clone(),
        home: home.to_owned(),
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut homes = self.core.energy_live.homes();
        if let Some(h) = homes.get_mut(&self.home) {
            h.holders = h.holders.saturating_sub(1);
            if h.holders == 0 {
                h.today = None;
                h.today_until = None;
                h.today_next = None;
            }
        }
    }
}

// ------------------------------------------------------------------ what it gives

/// A role's parts together: their power, and whether one of them is stale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub w: f64,
    pub stale: bool,
}

/// One part now.
#[derive(Debug, Clone, PartialEq)]
pub struct PartNow {
    pub device: String,
    pub part: String,
    /// None: counted nowhere.
    pub role: Option<Role>,
    /// Found, not used: the role its question asks.
    pub asked: Option<Role>,
    pub top: bool,
    /// Its power now, as read (inverted where set, or estimated).
    pub w: Option<f64>,
    pub estimated: bool,
    pub stale: bool,
    /// When its power was read (ms since 1970); none for an estimate.
    pub at: Option<i64>,
}

/// One of the grid's phases now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phase {
    pub phase: u8,
    pub w: f64,
    /// Current, in amperes, where measured.
    pub a: Option<f64>,
    /// Voltage, in volts, where measured.
    pub v: Option<f64>,
    /// Its current over the main fuse's, where both are known
    /// ([`phases::phase_load`]).
    pub load: Option<f64>,
}

/// A home's power now with every part: what each person's `energy` is cut
/// from, for the core's own readers (the home's Energy device). The home's
/// streams (`grid`, `solar`, `battery`, `home`) are signed from the home's
/// side, what feeds the home above zero; a part's own values (`parts`,
/// `chargers`, `phases`, which are the grid's) positive into the part.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// The grid parts together, positive drawn; none without a grid part
    /// whose power was read.
    pub grid: Option<Node>,
    /// What the solar parts produce, at least 0.
    pub solar: Option<Node>,
    /// The batteries together, positive discharging into the home, below
    /// zero charging.
    pub battery: Option<Node>,
    /// The batteries' level, in %: weighted by their capacities when every
    /// battery with a level has one, else their mean ([`level_of`]).
    pub level: Option<f64>,
    pub chargers: Vec<PartNow>,
    /// What the home uses now: with a grid, its balance; else its home
    /// parts'.
    pub home: Option<f64>,
    /// What the top-level consumers and chargers draw, measured and
    /// estimated.
    pub measured_w: f64,
    pub estimated_w: f64,
    /// With `home`: the home's use less those two.
    pub unknown_w: Option<f64>,
    /// With `grid`: where the power goes now, from each source to each
    /// sink ([`split_now`]).
    pub split: Option<Split>,
    pub phases: Vec<Phase>,
    /// Every part the topic counts or waits on, by device and part.
    pub parts: Vec<PartNow>,
    /// The questions waiting ([`questions`]).
    pub questions: usize,
    /// Water now; none in a home with no water part.
    pub water: Option<WaterNow>,
    /// Gas now; none in a home with no gas part.
    pub gas: Option<GasNow>,
}

/// Water now (`EnergyLive.water`): the top-level water parts' flows added,
/// and while one of them runs, the earliest start of their runs and the
/// whole minutes since (what an alert on water running reads).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterNow {
    /// In litres a minute.
    pub flow_l_min: f64,
    /// While water runs, the whole minutes from `since` to now, never below
    /// 0; 0 otherwise.
    pub minutes: i64,
    /// While water runs: the earliest start of the runs going on (ms since
    /// 1970).
    pub since: Option<i64>,
}

/// Gas now (`EnergyLive.gas`): the top-level gas parts' flows added, in
/// litres a minute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GasNow {
    pub flow_l_min: f64,
}

impl PartNow {
    fn of(k: &Key, p: &Part) -> PartNow {
        PartNow {
            device: k.0.clone(),
            part: k.1.clone(),
            role: p.counting.role,
            asked: p.counting.asked,
            top: p.counting.top,
            w: p.w(),
            estimated: p.estimate.is_some(),
            stale: p.stale && p.tracked(),
            at: p.power.filter(|_| p.estimate.is_none()).map(|(_, at)| at),
        }
    }
}

/// The parts of a role together, each part's power taken by `f`: given
/// when one of them was read.
fn node<'a>(parts: impl Iterator<Item = &'a Part>, role: Role, f: impl Fn(f64) -> f64) -> Option<Node> {
    let mut out: Option<Node> = None;
    let mut stale = false;
    for p in parts.filter(|p| p.counting.role == Some(role) && p.power_of.is_some()) {
        stale |= p.stale;
        if let Some(w) = p.w() {
            let n = out.get_or_insert(Node { w: 0.0, stale: false });
            n.w += f(w);
        }
    }
    out.map(|n| Node { stale, ..n })
}

/// The parts above a part in the home's device tree, nearest first, while
/// each is a part the topic holds; at most [`roles::MAX_LEVELS`].
fn ancestors<'a>(h: &'a Home, k: &Key) -> impl Iterator<Item = (&'a Key, &'a Part)> + 'a {
    let mut next = h.parts.get(k).and_then(|p| p.parent.as_ref());
    let mut n = 0;
    std::iter::from_fn(move || {
        n += 1;
        if n > roles::MAX_LEVELS {
            return None;
        }
        let (key, p) = h.parts.get_key_value(next?)?;
        next = p.parent.as_ref();
        Some((key, p))
    })
}

/// A home's figures at the wall clock's `wall`: the consumers', chargers',
/// gas's and water's from the parts `counted` lets through; the roles'
/// from every part in a home with a grid part (they are the grid's to
/// give, whole), else from those `counted` lets through too.
fn figures(h: &Home, counted: impl Fn(&Key) -> bool, wall: i64) -> Snapshot {
    let grid_part = h.parts.values().any(|p| p.counting.role == Some(Role::Grid));
    let role_counted = &counted;
    let parts = || {
        h.parts
            .iter()
            .filter(move |(k, _)| grid_part || role_counted(k))
            .map(|(_, p)| p)
    };
    // Each role's top level, as `GET /energy` counts it: a part inside a
    // part of its own role counts in that one (energy/roles.rs's nesting).
    let tops = || {
        h.parts
            .iter()
            .filter(move |(k, _)| grid_part || role_counted(k))
            .filter(|(k, p)| !ancestors(h, k).any(|(_, a)| a.counting.role == p.counting.role))
            .map(|(_, p)| p)
    };
    let grid = node(tops(), Role::Grid, |w| w);
    let solar = node(tops(), Role::Solar, |w| (-w).max(0.0));
    // Signed from the home's side: what a battery discharges feeds it.
    let battery = node(tops(), Role::Battery, |w| -w);
    let home_part = node(tops(), Role::Home, |w| w);
    let levels: Vec<(f64, Option<f64>)> = parts()
        .filter(|p| p.counting.role == Some(Role::Battery))
        .filter_map(|p| p.level.map(|l| (l, p.capacity)))
        .collect();
    let level = level_of(&levels);
    // What came from a car (a charger below zero) feeds the home.
    let from_car: f64 = tops()
        .filter(|p| p.counting.role == Some(Role::Charger))
        .filter_map(Part::w)
        .map(|w| (-w).max(0.0))
        .sum();
    let home = match grid {
        Some(g) => Some(g.w + solar.map_or(0.0, |s| s.w) + battery.map_or(0.0, |b| b.w) + from_car),
        None => home_part.map(|n| n.w),
    };
    // The moment's powers, each at least 0, split into the flows.
    let split = grid.map(|g| {
        let b = battery.map_or(0.0, |b| b.w);
        split_now(&Step {
            drawn: g.w.max(0.0),
            returned: (-g.w).max(0.0),
            produced: solar.map_or(0.0, |s| s.w),
            charged: (-b).max(0.0),
            discharged: b.max(0.0),
            from_car,
        })
    });
    let (mut measured, mut estimated) = (0.0, 0.0);
    let mut chargers = Vec::new();
    for (k, p) in &h.parts {
        let use_ = matches!(p.counting.role, Some(Role::Consumer | Role::Charger));
        if !use_ || !counted(k) {
            continue;
        }
        if p.counting.role == Some(Role::Charger) && p.power_of.is_some() {
            chargers.push(PartNow::of(k, p));
        }
        // At the top for this person: no part above it that they see and
        // that counts what it uses (a plug under an unseen, excluded or
        // removed circuit is at the top).
        let uses = |q: &Part| matches!(q.counting.role, Some(Role::Consumer | Role::Charger));
        if ancestors(h, k).any(|(a, q)| uses(q) && counted(a)) {
            continue;
        }
        match (p.estimated, p.w()) {
            (Some(w), _) => estimated += w.max(0.0),
            (None, Some(w)) => measured += w.max(0.0),
            _ => {}
        }
    }
    let mut phases: Vec<Phase> = Vec::new();
    for n in 1..=3u8 {
        let of: Vec<&Part> = parts()
            .filter(|p| p.phase == Some(n) && p.power.is_some())
            .collect();
        if of.is_empty() {
            continue;
        }
        let sum = |f: &dyn Fn(&Part) -> Option<f64>| {
            let xs: Vec<f64> = of.iter().filter_map(|p| f(p)).collect();
            (!xs.is_empty()).then(|| xs.iter().sum::<f64>())
        };
        let voltages: Vec<f64> = of.iter().filter_map(|p| p.voltage).collect();
        let a = sum(&|p| p.current);
        phases.push(Phase {
            phase: n,
            w: sum(&|p| p.w()).unwrap_or(0.0),
            a,
            v: (!voltages.is_empty()).then(|| voltages.iter().sum::<f64>() / voltages.len() as f64),
            load: phases::phase_load(a, h.amps),
        });
    }
    Snapshot {
        grid,
        solar,
        battery,
        level,
        chargers,
        home,
        measured_w: measured,
        estimated_w: estimated,
        unknown_w: home.map(|x| x - measured - estimated),
        split,
        phases,
        parts: Vec::new(),
        questions: questions(h, &counted),
        water: medium_of(h, Role::Water, &counted, wall).map(|(flow, since)| WaterNow {
            flow_l_min: flow,
            // Never below 0, should the wall clock step back behind `since`.
            minutes: since.map_or(0, |s| (wall - s).div_euclid(MINUTE_MS).max(0)),
            since,
        }),
        gas: medium_of(h, Role::Gas, &counted, wall).map(|(flow, _)| GasNow { flow_l_min: flow }),
    }
}

/// Water or gas (`role`) of the parts `counted` lets through, at `wall`:
/// none without one of them; else the top-level ones' flows now added and
/// the earliest start of their runs going on.
fn medium_of(h: &Home, role: Role, counted: impl Fn(&Key) -> bool, wall: i64) -> Option<(f64, Option<i64>)> {
    let of: Vec<&Part> = h
        .parts
        .iter()
        .filter(|(k, p)| p.counting.role == Some(role) && counted(k))
        .map(|(_, p)| p)
        .collect();
    if of.is_empty() {
        return None;
    }
    // A sub-meter is inside its parent's figure.
    let top: Vec<&Medium> = of
        .iter()
        .filter(|p| p.counting.top)
        .filter_map(|p| p.medium.as_ref())
        .collect();
    Some((
        top.iter().map(|x| x.flow_now(wall)).sum(),
        top.iter().filter_map(|x| x.since(wall)).min(),
    ))
}

/// The batteries' level from each one's level and capacity: weighted by
/// the capacities when every battery with a level has one above 0, else
/// their mean; none without a level.
fn level_of(levels: &[(f64, Option<f64>)]) -> Option<f64> {
    if levels.is_empty() {
        return None;
    }
    let capacities: Option<Vec<f64>> = levels.iter().map(|(_, c)| c.filter(|c| *c > 0.0)).collect();
    Some(match capacities {
        Some(c) => levels.iter().zip(&c).map(|((l, _), c)| l * c).sum::<f64>() / c.iter().sum::<f64>(),
        None => levels.iter().map(|(l, _)| l).sum::<f64>() / levels.len() as f64,
    })
}

/// Where power comes from now (`EnergyLive.flows`' `from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    Grid,
    Sun,
    Battery,
    /// A car giving energy back through its charger.
    Car,
}

/// Where power goes now (`EnergyLive.flows`' `to`). The car is under the
/// house: its charging is the home's use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Sink {
    Home,
    Battery,
    Grid,
}

/// Power going from a source to a sink now, in watts, above 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flow {
    pub from: Source,
    pub to: Sink,
    pub w: f64,
}

/// Where the moment's power goes, in watts: each pair of the flows' rules
/// (docs/contracts/api.md, "Sun, battery and flows").
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Split {
    pub grid_home: f64,
    pub grid_battery: f64,
    pub sun_home: f64,
    pub sun_battery: f64,
    pub sun_grid: f64,
    pub battery_home: f64,
    pub battery_grid: f64,
    pub car_home: f64,
}

impl Split {
    /// The pairs with power above 0 (`EnergyLive.flows`), the home's first.
    pub fn flows(&self) -> Vec<Flow> {
        [
            (Source::Grid, Sink::Home, self.grid_home),
            (Source::Sun, Sink::Home, self.sun_home),
            (Source::Battery, Sink::Home, self.battery_home),
            (Source::Car, Sink::Home, self.car_home),
            (Source::Sun, Sink::Battery, self.sun_battery),
            (Source::Grid, Sink::Battery, self.grid_battery),
            (Source::Sun, Sink::Grid, self.sun_grid),
            (Source::Battery, Sink::Grid, self.battery_grid),
        ]
        .into_iter()
        .filter(|(_, _, w)| *w > 0.0)
        .map(|(from, to, w)| Flow { from, to, w })
        .collect()
    }
}

/// The moment's powers, in watts, split into flows by the rule of the
/// balance ([`balance::split`], the same for watts as for watt-hours): the
/// one place the live topic splits power. The home's own figure (`home.w`)
/// stays as the powers give it, below zero while energy is returned that no
/// source counted gives; nothing flows into the home then.
pub fn split_now(p: &Step) -> Split {
    let s = balance::split(p);
    Split {
        grid_home: s.grid_home,
        grid_battery: s.grid_battery,
        sun_home: s.sun_home,
        sun_battery: s.sun_battery,
        sun_grid: s.sun_grid,
        battery_home: s.battery_home,
        battery_grid: s.battery_grid,
        car_home: s.car_home,
    }
}

/// The questions waiting of the devices `counted` lets through, every kind
/// as `GET /energy/roles` lists them (energy/roles.rs, `questions`: one per
/// device and role asked, each covering at most [`roles::MAX_QUESTION_PARTS`] of its
/// parts, and `replaced`).
fn questions(h: &Home, counted: impl Fn(&Key) -> bool) -> usize {
    h.asked.iter().filter(|k| counted(k)).count()
}

/// A home's power now with every part, built from the model the first
/// time it is asked for.
pub fn snapshot(core: &Arc<Core>, home: &str) -> Snapshot {
    start(core);
    let m = lock(&core.model);
    let live = &core.energy_live;
    // A home with energy off keeps no state: built for this answer alone.
    if !m.energy.on(home) {
        let h = Home::new(live, &m, home);
        let mut s = figures(&h, |_| true, live.wall());
        s.parts = h.parts.iter().map(|(k, p)| PartNow::of(k, p)).collect();
        return s;
    }
    let mut homes = live.homes();
    let (h, _) = home_in(live, &mut homes, &m, home);
    let mut s = figures(h, |_| true, live.wall());
    s.parts = h.parts.iter().map(|(k, p)| PartNow::of(k, p)).collect();
    s
}

/// The places of `home` given to one person who lives there, with that
/// person: named, above `none`, in that one person's own rights and in no
/// group's (the rule of a room given to one person, as `GET /energy`'s
/// rooms follow it). A place given to a visitor alone is no one's own.
fn given_rooms(m: &Model, home: &str) -> HashMap<String, String> {
    let own: Vec<(&str, &Rights)> = if m.building.on {
        m.building
            .members
            .iter()
            .filter(|((h, _), _)| h == home)
            .map(|((_, person), x)| (person.as_str(), &x.own))
            .collect()
    } else {
        m.people.iter().map(|(id, x)| (id.as_str(), &x.own)).collect()
    };
    let mut given: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (person, rights) in own {
        for (place, r) in &rights.places {
            if *r >= Right::See && place != home && m.place_home(place) == Some(home) {
                given.entry(place.as_str()).or_default().push(person);
            }
        }
    }
    for g in m.groups.in_scope(&crate::groups::scope(m, home)) {
        for (place, r) in &g.rights.places {
            if *r >= Right::See {
                given.remove(place.as_str());
            }
        }
    }
    given
        .into_iter()
        .filter_map(|(place, people)| match people[..] {
            [one] if crate::presence::lives_here(m, home, one) => Some((place.to_owned(), one.to_owned())),
            _ => None,
        })
        .collect()
}

fn w(x: f64) -> Json {
    json!(round(x, 1))
}

/// The flows `flows` lists at most.
pub const MAX_FLOWS: usize = 12;

fn source_name(s: Source) -> &'static str {
    match s {
        Source::Grid => "grid",
        Source::Sun => "sun",
        Source::Battery => "battery",
        Source::Car => "car",
    }
}

fn sink_name(s: Sink) -> &'static str {
    match s {
        Sink::Home => "home",
        Sink::Battery => "battery",
        Sink::Grid => "grid",
    }
}

fn node_json(n: Node) -> Json {
    let mut v = json!({ "w": w(n.w) });
    if n.stale {
        v["stale"] = json!(true);
    }
    v
}

fn part_json(p: &PartNow, estimated: bool) -> Json {
    let mut v = json!({ "device": p.device, "part": p.part, "w": w(p.w.unwrap_or(0.0)) });
    if estimated {
        v["estimated"] = json!(p.estimated);
    }
    if p.stale {
        v["stale"] = json!(true);
    }
    v
}

/// The topic for `p` (`EnergyLive`): the home's figures, the grid with its
/// low-carbon share now and every one of `today`'s for someone who may see
/// a grid part; in a home with none, the sun, the battery and the home each
/// the sum of the parts of that role they may see, and of `today` (worked
/// out once with every part) only the figures whose parts they all see
/// ([`today_json`]); the chargers, devices, measured and estimated power of
/// the parts they may see, a device or a charger in a room given to
/// another person counted but not named, and the questions for someone who
/// may configure the home.
fn view(m: &Model, h: &Home, p: &Principal, wall: i64) -> Json {
    let sees = |k: &Key| p.device_right(m, &k.0) >= Right::See;
    let f = figures(h, sees, wall);
    let seen = |r: Role| h.parts.iter().any(|(k, x)| x.counting.role == Some(r) && sees(k));
    let grid_part = h.parts.values().any(|x| x.counting.role == Some(Role::Grid));
    let sees_grid = grid_part && seen(Role::Grid);
    // With a grid part, the home's figures are the grid's to give.
    let by_role = |r: Role| if grid_part { sees_grid } else { seen(r) };
    let (sees_home, sees_solar, sees_battery) =
        (by_role(Role::Home), by_role(Role::Solar), by_role(Role::Battery));
    let mut v = json!({
        "at": format_rfc3339(now_ms()),
        "measured_w": w(f.measured_w),
        "estimated_w": w(f.estimated_w),
    });
    if sees_grid && let Some(g) = f.grid {
        v["grid"] = node_json(g);
        v["grid"]["low_carbon"] = low_carbon::now(m);
    }
    if sees_solar && let Some(s) = f.solar {
        v["solar"] = node_json(s);
    }
    if sees_battery && let Some(b) = f.battery {
        v["battery"] = node_json(b);
        if let Some(l) = f.level {
            v["battery"]["level"] = w(l);
        }
    }
    if sees_home && let Some(home) = f.home {
        v["home"] = json!({ "w": w(home) });
        v["unknown_w"] = w(f.unknown_w.unwrap_or(0.0));
    }
    // The flows go with the grid, to whoever may see a grid part.
    if sees_grid
        && v["home"].is_object()
        && let Some(split) = &f.split
    {
        v["home"]["from"] = json!({
            "grid": w(split.grid_home),
            "sun": w(split.sun_home),
            "battery": w(split.battery_home),
            "car": w(split.car_home),
        });
        v["flows"] = split
            .flows()
            .iter()
            .map(|x| (x, round(x.w, 1)))
            .filter(|(_, watts)| *watts > 0.0)
            .take(MAX_FLOWS)
            .map(|(x, watts)| json!({ "from": source_name(x.from), "to": sink_name(x.to), "w": watts }))
            .collect();
    }
    // The chargers and the parts drawing the most, of those the person may
    // see and may have named: not those in a room given to someone else.
    let owners = if p.is_admin() {
        HashMap::new()
    } else {
        given_rooms(m, &p.home)
    };
    let named = |device: &str| {
        let Some(d) = m.devices.get(device) else {
            return false;
        };
        d.in_no_room()
            || d.place.as_ref().is_none_or(|x| {
                m.place_chain(x)
                    .iter()
                    .all(|y| owners.get(y).is_none_or(|o| *o == p.person))
            })
    };
    let chargers: Vec<Json> = f
        .chargers
        .iter()
        .filter(|c| named(&c.device))
        .take(MAX_CHARGERS)
        .map(|c| part_json(c, false))
        .collect();
    if !chargers.is_empty() {
        v["chargers"] = json!(chargers);
    }
    let mut devices: Vec<PartNow> = h
        .parts
        .iter()
        .filter(|(k, x)| {
            matches!(x.counting.role, Some(Role::Consumer | Role::Charger)) && sees(k) && named(&k.0)
        })
        .map(|(k, x)| PartNow::of(k, x))
        .filter(|x| x.w.is_some_and(|w| w > 0.0))
        .collect();
    devices.sort_by(|a, b| {
        b.w.unwrap_or(0.0)
            .total_cmp(&a.w.unwrap_or(0.0))
            .then_with(|| (&a.device, &a.part).cmp(&(&b.device, &b.part)))
    });
    v["devices"] = devices
        .iter()
        .take(MAX_DEVICES)
        .map(|x| part_json(x, true))
        .collect();
    if sees_grid && !f.phases.is_empty() {
        v["phases"] = f
            .phases
            .iter()
            .map(|x| {
                let mut o = json!({ "phase": x.phase, "w": w(x.w) });
                if let Some(a) = x.a {
                    o["a"] = json!(round(a, 2));
                }
                if let Some(volts) = x.v {
                    o["v"] = w(volts);
                }
                if let Some(l) = x.load {
                    o["load"] = json!(round(l, 3));
                }
                o
            })
            .collect();
    }
    // A day that has passed is left out until the new one is worked out.
    if let Some(t) = h
        .today
        .as_ref()
        .filter(|_| h.today_until.is_none_or(|u| u > wall))
    {
        v["today"] = today_json(h, t, sees, grid_part, sees_grid);
    }
    if p.is_admin() || p.rights.home >= Right::Configure {
        v["questions"] = json!(f.questions);
    }
    // Gas and water, each to whoever may see a part of that role.
    if let Some(x) = f.water {
        v["water"] = json!({ "flow_l_min": round(x.flow_l_min, 3), "minutes": x.minutes });
        if let Some(since) = x.since {
            v["water"]["since"] = json!(format_rfc3339(since));
        }
    }
    if let Some(x) = f.gas {
        v["gas"] = json!({ "flow_l_min": round(x.flow_l_min, 3) });
    }
    v
}

/// `today` for someone who sees the parts `sees` lets through. With a grid
/// part (`grid_part`) every figure goes to whoever may see one
/// (`sees_grid`). Without one, `today` being the home's with every part,
/// each figure goes only to someone who sees every part it is made of:
/// `produced_wh` every solar part, `charged_wh` and `discharged_wh` every
/// battery part, `home_wh` and `cost` (with `currency`) every part of the
/// home's electricity the topic holds, a home part among them (the home's
/// use is its home parts', and `GET /energy`'s cost is every part's).
/// `drawn_wh` and `returned_wh` need a grid part.
fn today_json(h: &Home, t: &Today, sees: impl Fn(&Key) -> bool, grid_part: bool, sees_grid: bool) -> Json {
    let all_seen = |of: &dyn Fn(&Part) -> bool| {
        let mut parts = h.parts.iter().filter(|(_, p)| of(p)).peekable();
        parts.peek().is_some() && parts.all(|(k, _)| sees(k))
    };
    let role = |r: Role| move |p: &Part| p.counting.role == Some(r);
    let (sun, batteries, home) = if grid_part {
        (sees_grid, sees_grid, sees_grid)
    } else {
        let electricity = all_seen(&|p| {
            (p.counting.role.is_some() || p.counting.asked.is_some())
                && !matches!(p.counting.role, Some(Role::Gas | Role::Water))
        });
        (
            all_seen(&role(Role::Solar)),
            all_seen(&role(Role::Battery)),
            electricity && all_seen(&role(Role::Home)),
        )
    };
    let mut o = json!({ "at": format_rfc3339(t.at) });
    let mut put = |k: &str, x: Option<f64>, ok: bool| {
        if let Some(x) = x.filter(|_| ok) {
            o[k] = json!(round(x, 1));
        }
    };
    put("drawn_wh", t.drawn_wh, sees_grid);
    put("returned_wh", t.returned_wh, sees_grid);
    put("produced_wh", t.produced_wh, sun);
    put("charged_wh", t.charged_wh, batteries);
    put("discharged_wh", t.discharged_wh, batteries);
    put("home_wh", t.home_wh, home);
    if home {
        if let Some(c) = t.cost {
            o["cost"] = json!(round(c, 4));
        }
        if let Some(c) = &t.currency {
            o["currency"] = json!(c);
        }
    }
    o
}

/// The topic's state for `p`: their home's power now, as they may see it.
pub fn state(core: &Arc<Core>, p: &Principal) -> Json {
    start(core);
    let m = lock(&core.model);
    let live = &core.energy_live;
    let mut homes = live.homes();
    let (h, _) = home_in(live, &mut homes, &m, &p.home);
    view(&m, h, p, live.wall())
}

/// The topic on one event connection (ws.rs): held from its `sub` until it
/// lets go, and what it sent last, so that a change its person cannot see
/// sends nothing.
#[derive(Default)]
pub struct Conn {
    hold: Option<Hold>,
    /// The object last sent, without its `at`.
    last: Option<Json>,
}

fn bare(v: &Json) -> Json {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("at");
    }
    v
}

impl Conn {
    /// The topic was subscribed and its state `data` sent.
    pub fn sub(&mut self, core: &Arc<Core>, p: &Principal, data: &Json) {
        if self.hold.is_none() {
            self.hold = Some(hold(core, &p.home));
        }
        self.last = Some(bare(data));
    }

    /// A topic let go of (`unsub`, or every topic when the page must
    /// subscribe again).
    pub fn unsub(&mut self, topic: &str) {
        if topic == TOPIC {
            self.hold = None;
            self.last = None;
        }
    }

    /// The frame for a change of `home`'s topic: the whole object again,
    /// none when this connection does not hold it or its person's object is
    /// as it was.
    pub fn changed(&mut self, core: &Arc<Core>, p: &Principal, home: &str) -> Option<Json> {
        if self.hold.is_none() || home != p.home {
            return None;
        }
        let v = state(core, p);
        let b = bare(&v);
        if self.last.as_ref() == Some(&b) {
            return None;
        }
        self.last = Some(b);
        Some(json!({ "type": "changed", "topic": TOPIC, "data": v }))
    }
}

#[cfg(test)]
mod tests;
