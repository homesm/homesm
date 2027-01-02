//! The home's balance (docs/contracts/api.md, "Energy", "Sun, battery and
//! flows"): in a home with a grid part, its streams step by step, where each
//! went (the flows), the batteries' contents carried by origin (the mix),
//! the ratios, the losses, CO₂ and the money the sun saved.
//!
//! Each role counts its top-level parts, as the home's use does (a part
//! below a parent of its own role is inside it). A step is 5 minutes where
//! every stream with energy in the hour has 5-minute rows that hold it, with
//! a reading of its own in each of the hour's steps, and where the steps
//! place at least as much as the hour as a whole and bring the home no more
//! than its use and the timing threshold; else the hour. A step's figures
//! are put to their hour's exactly, so the steps of an hour add up to it,
//! and the grid's drawn and returned in a step are netted as the hour's are
//! (`roles::grid_hour`). In each step home use is drawn + produced +
//! discharged + from the car − returned − charged. What was returned came
//! from the sun first, then from the battery; what charged the battery came
//! from the sun first, then from the grid; the rest of the sun, of the
//! discharge and of what was drawn went to the home, and what a car gave
//! back too. Every flow is at least 0, the flows into the home never exceed
//! its use, and what no source covers (returned beyond the sun and the
//! battery, charging beyond the sun and what was drawn) is said apart
//! (`home.unplaced_wh`), never put anywhere.
//!
//! The batteries' contents ([`Mix`]) are carried from step to step: in each
//! step the discharge takes the mix as it stands, then the charge adds its
//! energy at its origin's (the sun's free and without CO₂, the grid's at the
//! hour's import price and carbon intensity). A period's mix starts with the
//! energy stored at its start, of unknown origin, which counts as neither
//! sun nor cost nor CO₂. With a capacity for each battery, each day's losses
//! leave the mix at the day's end in proportion, so it holds what the
//! batteries hold, each side of a swap its own; without, what the mix still
//! holds leaves it at the bottom of each cycle (the level come down to the
//! lowest of the week before, or the state turned `empty`), so it never
//! holds more than one cycle. Either way the losses take their share of its
//! cost and CO₂.
//!
//! The sums ([`split`], [`Balance`], [`run`], [`losses`]) are pure functions
//! over plain per-step streams, so `GET /energy`, a closed day's rollup and
//! the live topic (with watts now) work them out alike; [`plan`] and
//! [`read`] gather what the answer needs beside the parts' energy (the
//! batteries' levels, states and capacities, the grid's carbon intensity,
//! each part's 5-minute steps), a chunk of rows at a time. A day's balance
//! ([`DayBalance`]) is worked out an hour at a time, keeping nothing of an
//! hour once it is counted, the hour as a whole by `balance_hour`, the rule
//! `GET /energy`'s home figures use: the rollup keeps a closed day's in its
//! document ([`rollup`], [`day_of`]), the next day starting from its mix,
//! and [`fill`] sums the closed days' documents and the running days' rows
//! into the answer, the mix carried from day to day.

use std::collections::BTreeMap;

use homesm_base::catalogue::Catalogue;
use homesm_base::time::{DAY, HOUR, MINUTE};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::closed;
use super::days::Sum;
use super::roles::{self, GridPart, Role};
use super::{
    Counted, MAX_DAYS, MAX_PARTS, RoleParts, Setup, Structure, Work, balance_hour, export_price, first_hour,
    ins_outs, newest_before, round,
};
use crate::api::Principal;
use crate::core::{Core, lock};
use crate::history::{self, StatRow};
use crate::model::{Model, Right};
use homesm_base::tz::TimeZone;

/// A step of the balance where 5-minute rows exist.
pub const STEP: i64 = 5 * MINUTE;
/// The steps of an hour, at most.
pub const STEPS_PER_HOUR: usize = 12;
/// Within this many watt-hours, a part's 5-minute rows hold its hour, and a
/// battery holds nothing.
pub const TOLERANCE_WH: f64 = 0.5;
/// The chargers listed in an answer.
pub const MAX_CHARGERS: usize = 50;
/// The flows of an answer: every pair from a source to a sink.
pub const MAX_FLOWS: usize = 8;
/// The batteries counted together, as the parts of an answer.
pub const MAX_BATTERIES: usize = MAX_PARTS;
/// Losses are given for a period of at least a day: 23 hours, the day the
/// clocks go forward.
pub const LOSSES_SPAN: i64 = 23 * HOUR;
/// Without a capacity, losses are given between two moments at the same
/// level at least this far apart, and a cycle's bottom is the lowest level
/// of this long before.
pub const WEEK: i64 = 7 * 24 * HOUR;
/// A level within this many percentage points of the lowest of the week
/// before is a cycle's bottom.
pub const BOTTOM_WITHIN: f64 = 1.0;
/// The rows kept of a battery's level, state or of the carbon intensity, the
/// newest: a period's hours and the week before it.
pub const MAX_ROWS: usize = (MAX_DAYS + 8) * DAY_HOURS;
/// The hour slots of a local day at most: 25 on the day the clocks go back,
/// one more where the offset is not whole hours.
pub const DAY_HOURS: usize = 26;

// ------------------------------------------------------------------ one step

/// One step's streams of the home, each at least 0 (below 0 counts as 0), in
/// one unit: watt-hours over a step for the balance, or watts now for the
/// live topic. A car's charging is home use and needs no stream of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// From the grid.
    pub drawn: f64,
    /// To the grid.
    pub returned: f64,
    /// By the sun: the solar parts' `exported`.
    pub produced: f64,
    /// Into the batteries.
    pub charged: f64,
    /// Out of the batteries.
    pub discharged: f64,
    /// Given back by the cars: their chargers' `exported`.
    pub from_car: f64,
}

impl Step {
    /// The home's use: drawn + produced + discharged + from the car −
    /// returned − charged; below zero when the meters are out of step.
    pub fn home(&self) -> f64 {
        self.drawn + self.produced + self.discharged + self.from_car - self.returned - self.charged
    }

    fn add(&mut self, o: &Step) {
        for (a, b) in self.fields().into_iter().zip(o.values()) {
            *a += b;
        }
    }

    fn values(&self) -> [f64; 6] {
        [
            self.drawn,
            self.returned,
            self.produced,
            self.charged,
            self.discharged,
            self.from_car,
        ]
    }

    fn fields(&mut self) -> [&mut f64; 6] {
        [
            &mut self.drawn,
            &mut self.returned,
            &mut self.produced,
            &mut self.charged,
            &mut self.discharged,
            &mut self.from_car,
        ]
    }
}

/// Where one step's streams went, in the step's unit: the flows from each
/// source to each sink, and the home's use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub grid_home: f64,
    pub grid_battery: f64,
    pub sun_home: f64,
    pub sun_battery: f64,
    pub sun_grid: f64,
    pub battery_home: f64,
    pub battery_grid: f64,
    pub car_home: f64,
    /// The home's use, 0 when the streams make it below zero: the flows into
    /// the home add up to it.
    pub home: f64,
    /// How far below zero the streams make the home's use (the meters out
    /// of step), 0 otherwise.
    pub disagree: f64,
    /// Returned beyond what the sun and the battery gave: no source covers
    /// it.
    pub unplaced_returned: f64,
    /// Charged beyond what the sun gave and what was drawn.
    pub unplaced_charged: f64,
}

impl Split {
    /// The flows, from and to as `EnergyFlow` names them, in the answer's
    /// order.
    pub fn flows(&self) -> [(&'static str, &'static str, f64); MAX_FLOWS] {
        [
            ("grid", "home", self.grid_home),
            ("grid", "battery", self.grid_battery),
            ("sun", "home", self.sun_home),
            ("sun", "battery", self.sun_battery),
            ("sun", "grid", self.sun_grid),
            ("battery", "home", self.battery_home),
            ("battery", "grid", self.battery_grid),
            ("car", "home", self.car_home),
        ]
    }

    /// What reached the home: the flows that end there, the home's use.
    pub fn home_in(&self) -> f64 {
        self.grid_home + self.sun_home + self.battery_home + self.car_home
    }

    /// What no source covered.
    pub fn unplaced(&self) -> f64 {
        self.unplaced_returned + self.unplaced_charged
    }

    fn add(&mut self, o: &Split) {
        self.grid_home += o.grid_home;
        self.grid_battery += o.grid_battery;
        self.sun_home += o.sun_home;
        self.sun_battery += o.sun_battery;
        self.sun_grid += o.sun_grid;
        self.battery_home += o.battery_home;
        self.battery_grid += o.battery_grid;
        self.car_home += o.car_home;
        self.home += o.home;
        self.disagree += o.disagree;
        self.unplaced_returned += o.unplaced_returned;
        self.unplaced_charged += o.unplaced_charged;
    }
}

/// Where one step's streams went: returned from the sun first, then from the
/// battery; charging from the sun first, then from the grid; the rest of the
/// sun, of the discharge and of what was drawn to the home, and what a car
/// gave back. The flows into the grid and the battery add up to what they
/// took less what no source covered; the flows into the home add up to its
/// use, those of each source in proportion where a source's rest would
/// reach past it. In any one unit (watt-hours, or watts for the live
/// topic), so `home.from` and the live flows are split by the same rules.
pub(crate) fn split(s: &Step) -> Split {
    let [drawn, returned, produced, charged, discharged, from_car] = s.values().map(|x| x.max(0.0));
    let sun_grid = returned.min(produced);
    let battery_grid = (returned - sun_grid).min(discharged);
    let sun_battery = charged.min(produced - sun_grid);
    let grid_battery = (charged - sun_battery).min(drawn);
    let home = drawn + produced + discharged + from_car - returned - charged;
    let mut f = Split {
        grid_home: drawn - grid_battery,
        grid_battery,
        sun_home: produced - sun_grid - sun_battery,
        sun_battery,
        sun_grid,
        battery_home: discharged - battery_grid,
        battery_grid,
        car_home: from_car,
        home: home.max(0.0),
        disagree: (-home).max(0.0),
        unplaced_returned: returned - sun_grid - battery_grid,
        unplaced_charged: charged - sun_battery - grid_battery,
    };
    // What reaches the home is never more than its use: what no source
    // covered comes off each flow to it in proportion.
    let into = f.home_in();
    if into > f.home {
        let k = if into > 0.0 { f.home / into } else { 0.0 };
        f.grid_home *= k;
        f.sun_home *= k;
        f.battery_home *= k;
        f.car_home *= k;
    }
    f
}

// ------------------------------------------------------------------ the batteries' contents

/// What the batteries hold, by origin: from the sun, from the grid, and of
/// unknown origin (what they held when the mix began, a charge no source
/// covered, a gain the meters show), with what the grid's share cost and
/// the CO₂ it brought.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Mix {
    pub sun_wh: f64,
    pub grid_wh: f64,
    pub unknown_wh: f64,
    /// What the energy from the grid cost, in the home's currency.
    pub cost: f64,
    /// The CO₂ of the energy from the grid, in grams.
    pub co2_g: f64,
}

/// What a discharge or a loss took from the mix: in all, from the sun, of
/// unknown origin, and the cost and CO₂ it carried.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Taken {
    pub wh: f64,
    pub sun_wh: f64,
    pub unknown_wh: f64,
    pub cost: f64,
    pub co2_g: f64,
}

impl Mix {
    /// What it holds.
    pub fn stored(&self) -> f64 {
        self.sun_wh + self.grid_wh + self.unknown_wh
    }

    /// What it holds of known origin.
    pub fn known(&self) -> f64 {
        self.sun_wh + self.grid_wh
    }

    /// The share from the sun of all it holds, what unknown origin holds
    /// counted as no sun: a discharged kWh carries it.
    pub fn solar_share(&self) -> Option<f64> {
        let s = self.stored();
        (s > TOLERANCE_WH).then(|| (self.sun_wh / s).clamp(0.0, 1.0))
    }

    /// What a kWh of all it holds cost, unknown origin counted as nothing.
    pub fn cost_per_kwh(&self) -> Option<f64> {
        let s = self.stored();
        (s > TOLERANCE_WH).then(|| self.cost / s * 1000.0)
    }

    /// Grams of CO₂ in a kWh of all it holds, unknown origin counted as none.
    pub fn co2_per_kwh(&self) -> Option<f64> {
        let s = self.stored();
        (s > TOLERANCE_WH).then(|| (self.co2_g / s * 1000.0).max(0.0))
    }

    /// A charge: from the sun, from the grid at the hour's price and
    /// intensity (per kWh), and of unknown origin.
    pub fn charge(&mut self, sun: f64, grid: f64, unknown: f64, price: Option<f64>, intensity: Option<f64>) {
        self.sun_wh += sun.max(0.0);
        self.grid_wh += grid.max(0.0);
        self.unknown_wh += unknown.max(0.0);
        self.cost += grid.max(0.0) / 1000.0 * price.unwrap_or(0.0);
        self.co2_g += grid.max(0.0) / 1000.0 * intensity.unwrap_or(0.0);
    }

    /// A discharge of `wh`: the mix as it stands, each origin in its share;
    /// beyond what it holds, of unknown origin.
    pub fn take(&mut self, wh: f64) -> Taken {
        let wh = wh.max(0.0);
        let stored = self.stored();
        if stored <= 0.0 {
            return Taken {
                wh,
                unknown_wh: wh,
                ..Taken::default()
            };
        }
        let f = (wh / stored).min(1.0);
        let t = Taken {
            wh,
            sun_wh: self.sun_wh * f,
            unknown_wh: self.unknown_wh * f + (wh - stored).max(0.0),
            cost: self.cost * f,
            co2_g: self.co2_g * f,
        };
        self.scale(1.0 - f);
        t
    }

    /// Losses of `wh`, taken in proportion, so its shares stay: what they
    /// took. Losses below zero (a gain the meters show) enter it as unknown
    /// origin and take no cost or CO₂.
    pub fn lose(&mut self, wh: f64) -> Taken {
        if wh < 0.0 {
            self.unknown_wh += -wh;
            return Taken {
                wh,
                ..Taken::default()
            };
        }
        let stored = self.stored();
        if stored <= 0.0 {
            return Taken {
                wh,
                ..Taken::default()
            };
        }
        let f = (wh / stored).min(1.0);
        let t = Taken {
            wh,
            sun_wh: self.sun_wh * f,
            unknown_wh: self.unknown_wh * f,
            cost: self.cost * f,
            co2_g: self.co2_g * f,
        };
        self.scale(1.0 - f);
        t
    }

    /// All it holds, as a cycle's losses at its bottom.
    pub fn empty(&mut self) -> Taken {
        let t = Taken {
            wh: self.stored(),
            sun_wh: self.sun_wh,
            unknown_wh: self.unknown_wh,
            cost: self.cost,
            co2_g: self.co2_g,
        };
        *self = Mix::default();
        t
    }

    fn scale(&mut self, f: f64) {
        self.sun_wh *= f;
        self.grid_wh *= f;
        self.unknown_wh *= f;
        self.cost *= f;
        self.co2_g *= f;
    }
}

// ------------------------------------------------------------------ hours and runs

/// One hour of the home's streams.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HourIn {
    /// The hour's start, UTC ms.
    pub start: i64,
    /// Its steps, oldest first: its twelve 5-minute steps, or the hour as one
    /// (at most [`STEPS_PER_HOUR`]).
    pub steps: Vec<Step>,
    /// The hour's import price per kWh, in the home's currency.
    pub price: Option<f64>,
    /// The grid's carbon intensity in the hour, g/kWh.
    pub intensity: Option<f64>,
    /// In a flat of a building, the building's sun it took in the hour (in
    /// its steps' `produced`, not their `drawn`) and its price per kWh: what
    /// reached the home of it costs that (energy/sharing.rs).
    pub shared: f64,
    pub shared_price: f64,
}

/// One hour of the balance: its streams and flows summed over its steps, and
/// what the energy that reached the home was made of.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HourOut {
    /// The hour's start, UTC ms.
    pub start: i64,
    /// Worked out by 5-minute step.
    pub by_step: bool,
    pub streams: Step,
    pub split: Split,
    /// Of the batteries' discharge to the home, from the sun, by the mix as
    /// it gave it.
    pub battery_home_sun: f64,
    /// Of the batteries' discharge to the grid, from the sun.
    pub battery_grid_sun: f64,
    /// Of the batteries' discharge, of unknown origin.
    pub battery_unknown: f64,
    /// What the energy that reached the home cost: the grid's at the hour's
    /// price, the batteries' at the mix's cost, a car's at the hour's price
    /// (its origin is not known), the sun's nothing; 0 without a price.
    pub cost_in: f64,
    /// The CO₂ of the energy that reached the home, in grams: the grid's and
    /// a car's at the hour's intensity, the batteries' at the mix's.
    pub co2_in: f64,
    /// What the batteries' energy returned to the grid had cost, at the mix.
    pub battery_grid_cost: f64,
    /// Each step's [`HourOut::share`] of a Wh: its sun, its cost at what the
    /// home paid, at the grid's import price, and its CO₂; one for an hour
    /// worked out whole.
    #[serde(skip)]
    pub per_step: Vec<[f64; 4]>,
    pub price: Option<f64>,
    pub intensity: Option<f64>,
}

impl HourOut {
    /// The sun in what reached the home: straight away, and through the
    /// batteries by their solar share.
    pub fn sun_in(&self) -> f64 {
        self.split.sun_home + self.battery_home_sun
    }

    /// `wh` used at home in the hour, by what the home's energy was made of:
    /// its share from the sun (Wh), its cost and its CO₂ (g). In an hour
    /// where nothing reached the home (the meters out of step), from the
    /// grid.
    pub fn share(&self, wh: f64) -> (f64, f64, f64) {
        let home = self.split.home_in();
        if home > 0.0 {
            let f = wh / home;
            (self.sun_in() * f, self.cost_in * f, self.co2_in * f)
        } else {
            (
                0.0,
                wh / 1000.0 * self.price.unwrap_or(0.0),
                wh / 1000.0 * self.intensity.unwrap_or(0.0),
            )
        }
    }
}

/// What a loss takes out of the mix.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Lost {
    /// So many watt-hours, in proportion (below zero: a gain the meters
    /// show, of unknown origin).
    Wh(f64),
    /// All it holds: the bottom of a cycle.
    All,
}

/// A loss of the batteries at a moment: a day's at its end, or a cycle's at
/// its bottom.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Loss {
    /// The moment, UTC ms.
    pub at: i64,
    pub lost: Lost,
}

/// What a loss took out of the mix.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Removed {
    pub at: i64,
    pub wh: f64,
    pub cost: f64,
    pub co2_g: f64,
}

/// The balance as it runs, an hour at a time: the mix carried from step to
/// step and the losses taken out of it at their moments. It keeps no hour.
#[derive(Debug, Clone, Default)]
pub struct Balance {
    mix: Mix,
    /// The losses to take, by their moment, and the next one.
    losses: Vec<Loss>,
    next: usize,
    /// What the losses took, oldest first.
    removed: Vec<Removed>,
    /// Each hour's steps' figures kept ([`HourOut::per_step`]): only for a
    /// charging session.
    keep_steps: bool,
}

impl Balance {
    /// A balance whose mix starts at `mix`, taking out each of `losses` (at
    /// most one per hour of the run and per bottom read) before the first
    /// hour that starts at or after its moment.
    pub fn new(mix: Mix, mut losses: Vec<Loss>) -> Balance {
        losses.sort_by_key(|l| l.at);
        Balance {
            mix,
            losses,
            ..Balance::default()
        }
    }

    /// The mix as it stands.
    pub fn mix(&self) -> &Mix {
        &self.mix
    }

    fn lose_until(&mut self, t: Option<i64>) {
        while let Some(l) = self.losses.get(self.next).filter(|l| t.is_none_or(|t| l.at <= t)) {
            let taken = match l.lost {
                Lost::Wh(wh) => self.mix.lose(wh),
                Lost::All => self.mix.empty(),
            };
            self.removed.push(Removed {
                at: l.at,
                wh: taken.wh,
                cost: taken.cost,
                co2_g: taken.co2_g,
            });
            self.next += 1;
        }
    }

    /// One hour, the hours given oldest first.
    pub fn hour(&mut self, h: &HourIn) -> HourOut {
        self.lose_until(Some(h.start));
        let mut o = HourOut {
            start: h.start,
            by_step: h.steps.len() > 1,
            price: h.price,
            intensity: h.intensity,
            ..HourOut::default()
        };
        let (price, intensity) = (h.price.unwrap_or(0.0), h.intensity.unwrap_or(0.0));
        // A discharge no flow placed: it leaves the mix as a loss, with its
        // cost and CO₂.
        let mut unplaced = Removed {
            at: h.start + HOUR,
            ..Removed::default()
        };
        for s in h.steps.iter().take(STEPS_PER_HOUR) {
            let f = split(s);
            o.streams.add(s);
            o.split.add(&f);
            // The discharge takes the mix as it stood before the step.
            let t = self.mix.take(s.discharged.max(0.0));
            let (home, grid) = if t.wh > 0.0 {
                (f.battery_home / t.wh, f.battery_grid / t.wh)
            } else {
                (0.0, 0.0)
            };
            o.battery_home_sun += t.sun_wh * home;
            o.battery_grid_sun += t.sun_wh * grid;
            o.battery_unknown += t.unknown_wh;
            o.battery_grid_cost += t.cost * grid;
            let rest = (1.0 - home - grid).max(0.0);
            if t.wh > 0.0 && rest > 1e-9 {
                unplaced.wh += t.wh * rest;
                unplaced.cost += t.cost * rest;
                unplaced.co2_g += t.co2_g * rest;
            }
            let unpriced = (f.grid_home + f.car_home) / 1000.0;
            let (cost, co2) = (
                t.cost * home + unpriced * price,
                t.co2_g * home + unpriced * intensity,
            );
            o.cost_in += cost;
            o.co2_in += co2;
            // What a Wh used at home in the step was made of and cost.
            let into = f.home_in();
            if self.keep_steps {
                o.per_step.push(if into > 0.0 {
                    let sun = f.sun_home + t.sun_wh * home;
                    [sun / into, cost / into, price / 1000.0, co2 / into]
                } else {
                    [0.0, price / 1000.0, price / 1000.0, intensity / 1000.0]
                });
            }
            self.mix.charge(
                f.sun_battery,
                f.grid_battery,
                f.unplaced_charged,
                h.price,
                h.intensity,
            );
        }
        if unplaced.wh > TOLERANCE_WH {
            self.removed.push(unplaced);
        }
        // The building's sun the flat took, at the building's solar price,
        // for what of it reached the home.
        if h.shared > 0.0 {
            o.cost_in += o.split.sun_home.min(h.shared) / 1000.0 * h.shared_price;
        }
        o
    }

    /// Takes the losses left and ends the run: the mix at its end and what
    /// the losses took.
    pub fn finish(mut self) -> (Mix, Vec<Removed>) {
        self.lose_until(None);
        (self.mix, self.removed)
    }
}

/// The balance over a run of hours, kept hour by hour: a closed day's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub hours: Vec<HourOut>,
    /// The mix at the run's start and at its end.
    pub mix_start: Mix,
    pub mix_end: Mix,
    /// What the losses took, oldest first.
    pub removed: Vec<Removed>,
}

/// The balance of `hours` (oldest first, at most a day's [`DAY_HOURS`] to be kept), the
/// mix starting at `mix`, the losses `losses` taken at their moments.
pub fn run(hours: &[HourIn], mix: Mix, losses: &[Loss]) -> Run {
    let mut b = Balance::new(mix, losses.to_vec());
    let out: Vec<HourOut> = hours.iter().map(|h| b.hour(h)).collect();
    let (mix_end, removed) = b.finish();
    Run {
        hours: out,
        mix_start: mix,
        mix_end,
        removed,
    }
}

// ------------------------------------------------------------------ levels and losses

/// Hourly figures from an hour on, one a slot, none where an hour has none:
/// a battery's last level in each hour, or the grid's mean carbon intensity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Series {
    /// The start of the first hour, UTC ms.
    pub first: i64,
    /// Each hour's figure from `first`, oldest first, at most [`MAX_ROWS`].
    pub hours: Vec<Option<f32>>,
}

impl Series {
    /// A series of the figures `list` (by the hour's start), for a test or a
    /// day's document.
    pub fn of(list: &[(i64, f32)]) -> Series {
        let first = list.iter().map(|(h, _)| *h).min().unwrap_or(0);
        let mut s = Series {
            first,
            ..Series::default()
        };
        for (h, x) in list {
            s.put(*h, Some(*x));
        }
        s
    }

    /// The slot of the hour at `hour`, when it is one of the series'.
    fn slot(&self, hour: i64) -> Option<usize> {
        let d = hour - self.first;
        (d >= 0 && d % HOUR == 0)
            .then(|| usize::try_from(d / HOUR).ok())
            .flatten()
    }

    /// Sets the hour at `hour`, the series growing to it (at most
    /// [`MAX_ROWS`] hours: one further on is not kept).
    fn put(&mut self, hour: i64, x: Option<f32>) {
        let Some(i) = self.slot(hour).filter(|i| *i < MAX_ROWS) else {
            return;
        };
        if self.hours.len() <= i {
            self.hours.resize(i + 1, None);
        }
        if let Some(v) = self.hours.get_mut(i) {
            *v = x;
        }
    }

    /// The figure of the hour at `hour`.
    pub fn at(&self, hour: i64) -> Option<f64> {
        let i = self.slot(hour)?;
        self.hours.get(i).copied().flatten().map(f64::from)
    }

    /// The hours with a figure, by the hour's start, oldest first.
    pub fn readings(&self) -> impl Iterator<Item = (i64, f32)> + '_ {
        let first = self.first;
        self.hours
            .iter()
            .zip(0i64..)
            .filter_map(move |(x, i)| Some((first + i * HOUR, (*x)?)))
    }

    /// The figure of the last hour with one that began before `t`.
    fn last_before(&self, t: i64) -> Option<f64> {
        let n = if t <= self.first {
            0
        } else {
            usize::try_from((t - self.first + HOUR - 1) / HOUR).unwrap_or(usize::MAX)
        };
        self.hours.iter().take(n).rev().find_map(|x| *x).map(f64::from)
    }
}

/// A battery part's capacity, levels and states over a period and the week
/// before it, within the span it counts in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    /// Its usable capacity, Wh: the person's, else the device's.
    pub capacity: Option<f64>,
    /// Its level before the hours read, %: its last reading before them, or
    /// for a part that replaced another, its last reading before it counted
    /// (what it held at the swap).
    pub before: Option<f64>,
    /// Its last level in each hour, the newest [`MAX_ROWS`] hours.
    pub hours: Series,
    /// Its state's changes, whether each is `empty`, oldest first, the newest
    /// [`MAX_ROWS`].
    pub states: Vec<(i64, bool)>,
    /// The hour it counts from, having replaced another part.
    pub from: Option<i64>,
    /// The hour another part counts from, having replaced it.
    pub until: Option<i64>,
}

impl Levels {
    /// Whether it counts at `t`: from the hour it replaced another part,
    /// before the hour another replaced it.
    pub fn alive(&self, t: i64) -> bool {
        self.from.is_none_or(|f| t >= f) && self.until.is_none_or(|u| t < u)
    }

    /// Its last reading in the hours that began before `t`, else the level
    /// before.
    fn last_before(&self, t: i64) -> Option<f64> {
        self.hours.last_before(t).or(self.before)
    }

    /// Its level at `t`, while it counts.
    pub fn at(&self, t: i64) -> Option<f64> {
        self.alive(t).then(|| self.last_before(t)).flatten()
    }

    /// Its level at the end of a span that ends at `t`, while it counted
    /// just before: an old part's at its swap.
    fn at_end(&self, t: i64) -> Option<f64> {
        self.alive(t - 1).then(|| self.last_before(t)).flatten()
    }

    /// Whether its state at `t` is `empty`.
    fn empty_at(&self, t: i64) -> bool {
        let i = self.states.partition_point(|(s, _)| *s <= t);
        self.alive(t)
            && i.checked_sub(1)
                .and_then(|j| self.states.get(j))
                .is_some_and(|s| s.1)
    }

    /// Only what falls within its span: the hours and states from `from`
    /// and before `until`; for a part that counts from `from`, the level
    /// before is its last reading before it (what it held at the swap).
    pub fn within(mut self) -> Levels {
        let (from, until) = (self.from, self.until);
        if let Some(l) = from.and_then(|f| self.hours.last_before(f)) {
            self.before = Some(l);
        }
        let inside = |t: i64| from.is_none_or(|f| t >= f) && until.is_none_or(|u| t < u);
        let first = self.hours.first;
        for (x, i) in self.hours.hours.iter_mut().zip(0i64..) {
            if !inside(first + i * HOUR) {
                *x = None;
            }
        }
        self.states.retain(|(t, _)| inside(*t));
        self
    }
}

/// Keeps the newest [`MAX_ROWS`] of `v`, oldest first.
pub fn newest<T>(v: &mut Vec<T>) {
    if v.len() > MAX_ROWS {
        v.drain(..v.len() - MAX_ROWS);
    }
}

/// The batteries counting at `t`.
fn alive<'a>(b: &'a [&'a Levels], t: i64) -> impl Iterator<Item = &'a Levels> + 'a {
    b.iter().copied().filter(move |x| x.alive(t))
}

/// The batteries' level together at `t`, %: weighted by their capacities
/// where each has one, else their mean; none unless each that counts then
/// has a level.
pub fn level(b: &[&Levels], t: i64) -> Option<f64> {
    let at: Vec<(f64, Option<f64>)> = alive(b, t)
        .map(|x| x.at(t).map(|l| (l, x.capacity)))
        .collect::<Option<_>>()?;
    if at.is_empty() {
        return None;
    }
    if at.iter().all(|(_, c)| c.is_some()) {
        let total: f64 = at.iter().filter_map(|(_, c)| *c).sum();
        if total > 0.0 {
            return Some(at.iter().map(|(l, c)| l * c.unwrap_or(0.0)).sum::<f64>() / total);
        }
    }
    Some(at.iter().map(|(l, _)| l).sum::<f64>() / at.len() as f64)
}

/// What the batteries that count at `t` hold then, Wh: each one's level
/// times its capacity; none unless each has both.
pub fn stored(b: &[&Levels], t: i64) -> Option<f64> {
    let mut any = false;
    let s = alive(b, t)
        .map(|x| {
            any = true;
            Some(x.at(t)? / 100.0 * x.capacity?)
        })
        .sum::<Option<f64>>()?;
    any.then_some(s)
}

/// What the batteries that counted just before `t` held at `t`, Wh: a
/// span's end, a swap's old part included.
fn stored_end(b: &[&Levels], t: i64) -> Option<f64> {
    let mut any = false;
    let s = b
        .iter()
        .filter(|x| x.alive(t - 1))
        .map(|x| {
            any = true;
            Some(x.at_end(t)? / 100.0 * x.capacity?)
        })
        .sum::<Option<f64>>()?;
    any.then_some(s)
}

/// What the batteries that count at `t` and whose level and capacity are
/// known hold then, Wh.
pub fn known_stored(b: &[&Levels], t: i64) -> f64 {
    alive(b, t)
        .filter_map(|x| Some(x.at(t)? / 100.0 * x.capacity?))
        .sum()
}

/// The capacity of the batteries that count at `t` together, Wh; none unless
/// each has one.
pub fn capacity(b: &[&Levels], t: i64) -> Option<f64> {
    let mut any = false;
    let c = alive(b, t)
        .map(|x| {
            any = true;
            x.capacity
        })
        .sum::<Option<f64>>()?;
    any.then_some(c)
}

/// The batteries' losses over a period.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Losses {
    /// The losses to take out of the mix, by their moment.
    pub each: Vec<Loss>,
    /// The period's, summed per day: given for a day or longer, never for an
    /// hour.
    pub wh: Option<f64>,
    /// With a capacity: what the batteries hold more at the period's end,
    /// summed over the spans, each side of a swap its own.
    pub stored_change: Option<f64>,
    /// Not of the whole period by its capacities: a day left out for want
    /// of a level, or worked out without a capacity between two moments at
    /// the same level at least a week apart.
    pub approximate: bool,
    /// The span the period's losses cover: what the mix lost within it is
    /// their cost and CO₂.
    pub span: (i64, i64),
    /// With a capacity: the spans' losses summed, whatever the period's
    /// length (none where no span had both ends).
    pub spans_wh: Option<f64>,
}

/// The losses of the batteries `b` from `from` to `until`, `moved(a, z)`
/// giving what they charged less what they discharged in the hours that
/// start from `a` to `z`.
///
/// With a capacity for each: each span between the local midnights
/// `midnights` and the swaps of a part replaced, whose ends both have what
/// the batteries hold (at a swap, the old part's at its end and the new
/// part's at its start), charged − discharged − the change of what they
/// hold, taken out of the mix at its end; the period's losses those spans'
/// when it is at least [`LOSSES_SPAN`] long, approximate when a span was
/// left out.
///
/// Without: the mix empties at the bottom of each cycle, once a cycle: when
/// the level comes down from above to within [`BOTTOM_WITHIN`] of the lowest
/// of the [`WEEK`] before, or every battery that counts turns `empty`; and
/// the period's losses are charged − discharged between its earliest and
/// latest day ends (`midnights`, local) at the same level (the same whole
/// percent) at least a week apart, the longest such span, approximate.
pub fn losses(
    b: &[&Levels],
    moved: &dyn Fn(i64, i64) -> f64,
    from: i64,
    until: i64,
    midnights: &[i64],
) -> Losses {
    let mut out = Losses {
        span: (from, until),
        ..Losses::default()
    };
    if b.is_empty() || until <= from {
        return out;
    }
    if b.iter().all(|x| x.capacity.is_some()) {
        let mut bounds = vec![from, until];
        bounds.extend(midnights.iter().copied());
        bounds.extend(b.iter().flat_map(|x| [x.from, x.until]).flatten());
        bounds.retain(|t| *t >= from && *t <= until);
        bounds.sort_unstable();
        bounds.dedup();
        let (mut sum, mut change) = (None, Some(0.0));
        for p in bounds.windows(2) {
            match (stored(b, p[0]), stored_end(b, p[1])) {
                (Some(a), Some(z)) => {
                    let wh = moved(p[0], p[1]) - (z - a);
                    out.each.push(Loss {
                        at: p[1],
                        lost: Lost::Wh(wh),
                    });
                    sum = Some(sum.unwrap_or(0.0) + wh);
                    change = change.map(|c| c + z - a);
                }
                _ => {
                    out.approximate = true;
                    change = None;
                }
            }
        }
        if until - from >= LOSSES_SPAN {
            out.wh = sum;
        }
        out.spans_wh = sum;
        out.stored_change = change;
        return out;
    }
    // The moments with a level or a state: the start, the end of each hour
    // with a reading, each change of state; from the week before the start.
    let mut moments: Vec<i64> = vec![from];
    for x in b {
        moments.extend(
            x.hours
                .readings()
                .map(|(h, _)| (h + HOUR).min(until))
                .filter(|t| *t >= from - WEEK && *t <= until),
        );
        moments.extend(
            x.states
                .iter()
                .map(|(t, _)| *t)
                .filter(|t| *t >= from && *t <= until),
        );
    }
    moments.sort_unstable();
    moments.dedup();
    let at: Vec<(i64, Option<f32>)> = moments
        .into_iter()
        .map(|t| (t, level(b, t).map(|l| l as f32)))
        .collect();
    // A cycle's bottom: the level come down from above to within a point of
    // the lowest of the week before, once, or every battery that counts
    // turned empty.
    let mut above = None;
    let mut empty = false;
    for (i, &(t, l)) in at.iter().enumerate() {
        let low = at[..i]
            .iter()
            .rev()
            .take_while(|(s, _)| *s >= t - WEEK)
            .filter_map(|(_, x)| x.map(f64::from))
            .reduce(f64::min);
        let now_above = match (l.map(f64::from), low) {
            (Some(l), Some(low)) => Some(l > low + BOTTOM_WITHIN),
            _ => None,
        };
        let mut counting = alive(b, t).peekable();
        let now_empty = counting.peek().is_some() && counting.all(|x| x.empty_at(t));
        let by_level = above == Some(true) && now_above == Some(false);
        if t > from && (by_level || (now_empty && !empty)) {
            out.each.push(Loss {
                at: t,
                lost: Lost::All,
            });
        }
        if now_above.is_some() {
            above = now_above;
        }
        empty = now_empty;
    }
    // The losses: between the earliest and latest day ends in the period
    // (the level at each local midnight, `midnights`, and at its start and
    // end where those are midnights) at the same whole percent, at least a
    // week apart, so they match the closed days' sums.
    let mut first_last: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
    let ends = midnights.iter().copied().filter(|t| *t >= from && *t <= until);
    for t in ends {
        if let Some(l) = level(b, t) {
            let e = first_last.entry(l.round() as i64).or_insert((t, t));
            e.0 = e.0.min(t);
            e.1 = e.1.max(t);
        }
    }
    let best = first_last
        .values()
        .filter(|(a, z)| z - a >= WEEK)
        .max_by(|x, y| (x.1 - x.0).cmp(&(y.1 - y.0)).then(y.0.cmp(&x.0)));
    if let Some(&(a, z)) = best {
        out.wh = Some(moved(a, z));
        out.approximate = true;
        out.span = (a, z);
    }
    out
}

// ------------------------------------------------------------------ 5-minute steps

/// A part's twelve 5-minute steps of an hour, each way (into it, out of it):
/// their energy, which have a row, and which have a reading of their own
/// (`n` at least 1), bit `i` for step `i`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HourSteps {
    pub wh: [[f32; STEPS_PER_HOUR]; 2],
    pub rows: [u16; 2],
    pub read: [u16; 2],
}

impl HourSteps {
    /// A 5-minute row of one way (0 into, 1 out of) into its step.
    fn put(&mut self, way: usize, r: &StatRow) {
        let i = (r.start.rem_euclid(HOUR) / STEP) as usize;
        self.put_step(
            way,
            i,
            r.sum.unwrap_or(0.0).max(0.0) as f32,
            r.n.is_some_and(|n| n >= 1),
        );
    }

    /// One way's step `i`: its energy, and whether its row was read.
    fn put_step(&mut self, way: usize, i: usize, wh: f32, read: bool) {
        let (Some(x), Some(slot)) = (self.wh.get_mut(way), self.rows.get_mut(way)) else {
            return;
        };
        if let Some(v) = x.get_mut(i) {
            *v = wh;
            *slot |= 1 << i;
            if let Some(r) = self.read.get_mut(way) {
                if read {
                    *r |= 1 << i;
                } else {
                    *r &= !(1 << i);
                }
            }
        }
    }

    /// Whether one way holds the hour's `wh` (within half a watt-hour) with
    /// a reading in each step of `inside` (the hour's steps inside the
    /// period); a way with nothing in the hour needs neither.
    fn holds(&self, way: usize, wh: f64, inside: u16) -> bool {
        if wh.abs() <= TOLERANCE_WH {
            return true;
        }
        let sum: f64 = self
            .wh
            .get(way)
            .map_or(0.0, |x| x.iter().map(|v| f64::from(*v)).sum());
        (sum - wh).abs() <= TOLERANCE_WH && self.read.get(way).is_some_and(|r| r & inside == inside)
    }

    fn at(&self, way: usize, i: usize) -> f64 {
        self.wh
            .get(way)
            .and_then(|x| x.get(i))
            .map_or(0.0, |v| f64::from(*v))
    }
}

/// The hours of a part's 5-minute steps, oldest first: at most the hours
/// of the 5-minute keep time.
pub type PartSteps = Vec<(i64, HourSteps)>;

/// The hours the 5-minute rows are kept for, and so the most a part's steps
/// hold.
pub const MAX_STEP_HOURS: usize = (crate::KEEP_HISTORY_MS / HOUR) as usize + 2;

// ------------------------------------------------------------------ what the answer reads

/// A battery part the answer reads for the balance.
#[derive(Debug, Clone, Default)]
struct BatteryPlan {
    /// Its place among the parts counted.
    k: usize,
    level: Option<i64>,
    /// Its state's value and the number of `empty` among its states.
    state: Option<(i64, i64)>,
    capacity: Option<f64>,
    from: Option<i64>,
    until: Option<i64>,
}

/// A part of the balance whose 5-minute rows the answer reads.
#[derive(Debug, Clone, Default)]
struct StepPlan {
    k: usize,
    /// Its values into it and out of it.
    values: [Option<i64>; 2],
    from: Option<i64>,
    until: Option<i64>,
}

/// What the answer reads for the balance beside the parts' energy: each
/// battery part's level, state and capacity, each balance part's 5-minute
/// rows, the grid's carbon intensity, and the mix the day before ended
/// with.
#[derive(Debug, Clone, Default)]
pub(super) struct Plan {
    home: String,
    batteries: Vec<BatteryPlan>,
    steps: Vec<StepPlan>,
    /// The first device by id with a carbon intensity, its value, and
    /// whether the person may see it.
    carbon: Option<(String, i64, bool)>,
}

impl Plan {
    fn is_empty(&self) -> bool {
        self.batteries.is_empty() && self.carbon.is_none() && self.steps.is_empty()
    }

    /// The values whose rows it reads.
    pub(super) fn values(&self) -> Vec<i64> {
        let mut out: Vec<i64> = self
            .batteries
            .iter()
            .flat_map(|b| b.level.into_iter().chain(b.state.map(|x| x.0)))
            .collect();
        out.extend(self.steps.iter().flat_map(|s| s.values.iter().flatten().copied()));
        out.extend(self.carbon.as_ref().map(|c| c.1));
        out
    }
}

/// What the answer read for the balance.
#[derive(Debug, Clone, Default)]
pub(super) struct Read {
    /// Each battery part's capacity, levels and states, with its place among
    /// the parts counted.
    pub(super) batteries: Vec<(usize, Levels)>,
    /// The device that gives the grid's carbon intensity, and whether the
    /// person may see it (`co2.source` only then).
    pub(super) carbon: Option<(String, bool)>,
    /// Its hourly mean intensity, g/kWh, the newest [`MAX_ROWS`] hours.
    pub(super) intensity: Series,
    /// Each balance part's 5-minute steps within the 5-minute keep time,
    /// with its place among the parts counted.
    pub(super) steps: Vec<(usize, PartSteps)>,
    /// The batteries' mix at the end of the closed day before the period,
    /// from its document, when the period begins at a local midnight.
    pub(super) mix_before: Option<Mix>,
}

impl Read {
    fn intensity_at(&self, hour: i64) -> Option<f64> {
        self.intensity.at(hour)
    }

    /// Part `k`'s 5-minute steps of the hour at `hour`.
    fn steps_of(&self, k: usize, hour: i64) -> Option<&HourSteps> {
        let (_, s) = self.steps.iter().find(|(j, _)| *j == k)?;
        let i = s.binary_search_by_key(&hour, |(h, _)| *h).ok()?;
        s.get(i).map(|(_, x)| x)
    }
}

/// Whether a part's 5-minute rows are read for the home's balance: a grid,
/// solar, battery or charger part's, every one of them.
pub(super) fn by_step(role: Role) -> bool {
    matches!(role, Role::Grid | Role::Solar | Role::Battery | Role::Charger)
}

/// What the answer reads for the balance of `p`'s home with the parts
/// `counted`: nothing for one device, nor where `p` may see no grid part
/// (the balance is not theirs) or the home has none.
pub(super) fn plan(m: &Model, p: &Principal, counted: &[Counted], one_device: bool) -> Plan {
    if one_device || !counted.iter().any(|c| c.role == Role::Grid && c.visible) {
        return Plan::default();
    }
    plan_of(m, &p.home, counted, &|id| p.device_right(m, id) >= Right::See)
}

/// What a home's balance reads with the parts `counted`, the carbon
/// intensity's device named where `sees` it. A battery's capacity is the
/// person's (`capacity_wh`), else its device's (`energy_storage.capacity`);
/// its level and state its `energy_storage`'s, of the part an
/// energy-from-power helper counts for a helper; each part read within the
/// hours it counts (a meter replaced up to the swap's hour, the one that
/// replaced it from there).
fn plan_of(m: &Model, home: &str, counted: &[Counted], sees: &dyn Fn(&str) -> bool) -> Plan {
    let catalogue = Catalogue::get()
        .capability("energy_storage")
        .and_then(|c| c.value("state"))
        .map(|v| v.options.clone())
        .unwrap_or_default();
    let batteries = counted
        .iter()
        .enumerate()
        .filter(|(_, c)| c.role == Role::Battery)
        .take(MAX_BATTERIES)
        .map(|(k, c)| {
            let (dev, part) = c
                .counts
                .clone()
                .unwrap_or_else(|| (c.device.clone(), c.part.clone()));
            let key = |value: &str| {
                (
                    dev.clone(),
                    part.clone(),
                    "energy_storage".to_owned(),
                    value.to_owned(),
                )
            };
            let positive = |x: f64| x.is_finite() && x > 0.0;
            let capacity = roles::stored(m, &dev, &part)
                .and_then(|e| e.capacity_wh)
                .filter(|x| positive(*x))
                .or_else(|| {
                    m.values
                        .get(&key("capacity"))
                        .and_then(|v| v.data.as_f64())
                        .filter(|x| positive(*x))
                });
            let options = m
                .devices
                .get(&dev)
                .and_then(|d| d.part_capability(&part, "energy_storage"))
                .and_then(|pc| pc.limits.get("state"))
                .and_then(|l| l.options.clone())
                .unwrap_or_else(|| catalogue.clone());
            let state = m.value_ids.get(&key("state")).copied().and_then(|v| {
                let i = options.iter().position(|o| o == "empty")?;
                Some((v, i64::try_from(i).ok()?))
            });
            BatteryPlan {
                k,
                level: m.value_ids.get(&key("level")).copied(),
                state,
                capacity,
                from: c.from_hour,
                until: c.until_hour,
            }
        })
        .collect();
    let steps = counted
        .iter()
        .enumerate()
        .filter(|(_, c)| by_step(c.role))
        .take(MAX_PARTS)
        .map(|(k, c)| StepPlan {
            k,
            values: [c.value, c.out],
            from: c.from_hour,
            until: c.until_hour,
        })
        .collect();
    let carbon = m.devices.values().filter(|d| d.home == home).find_map(|d| {
        d.info.parts.iter().find_map(|x| {
            m.value_ids
                .get(&(
                    d.id.clone(),
                    x.part.clone(),
                    "carbon_intensity".to_owned(),
                    "intensity".to_owned(),
                ))
                .map(|v| (d.id.clone(), *v, sees(&d.id)))
        })
    });
    Plan {
        home: home.to_owned(),
        batteries,
        steps,
        carbon,
    }
}

/// What the answer reads of a value's hourly rows at a time, a week, so that
/// a year's rows are never held at once.
const CHUNK: i64 = 7 * 24 * HOUR;

/// Reads what `plan` names from `from` to `to` ([`read_on`]) on the
/// database thread, inside the answer's call: the 5-minute steps of the
/// hours of `steps` alone (the days not answered from their documents, up
/// to the hour that runs at `now`); nothing for an empty plan.
pub(super) fn read(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<crate::history::History>,
    plan: &Plan,
    tz: &TimeZone,
    (from, to): (i64, i64),
    steps: &[(i64, i64)],
    now: i64,
) -> Result<Read, String> {
    if plan.is_empty() {
        return Ok(Read::default());
    }
    read_on(dbs, shared, plan, tz, (from, to), steps, now)
}

/// Reads what `plan` names, the stored rows and what is not written yet
/// together, as `GET /energy` reads a part's energy, a chunk of rows at a
/// time, each turned at once into what the balance keeps of it: each
/// battery's level (its last reading before the week before `from`, and each
/// hour's last from there to `to`) and state changes, each hour's mean
/// carbon intensity from `from` to `to`, each balance part's 5-minute steps
/// of the hours within `steps` from the 5-minute keep time at `now` (a day
/// of rows at a time, never past the hour that runs: a closed day answered
/// from its document needs none, nor does an hour to come), and, for a
/// period that begins at a local midnight, the mix the day before ended
/// with, from its summary (days.rs).
fn read_on(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<crate::history::History>,
    plan: &Plan,
    tz: &TimeZone,
    (from, to): (i64, i64),
    steps: &[(i64, i64)],
    now: i64,
) -> Result<Read, String> {
    let early = from - WEEK;
    // A value's hourly figures from `a` to `b` (the newest MAX_ROWS hours),
    // a week of rows at a time, a newer row in place of a stored one, each
    // kept as `keep` makes it.
    let hourly = |v: i64, a: i64, b: i64, keep: &dyn Fn(&StatRow) -> Option<f32>| -> Result<Series, String> {
        let a = a.max(b - MAX_ROWS as i64 * HOUR);
        let first = a - a.rem_euclid(HOUR);
        let n = usize::try_from((b - first + HOUR - 1) / HOUR)
            .unwrap_or(0)
            .min(MAX_ROWS);
        let mut out = Series {
            first,
            hours: vec![None; n],
        };
        let mut c = first;
        while c < b {
            let z = (c + CHUNK).min(b);
            for r in history::read_stats(dbs, v, c, z - 1, true, history::MAX_POINTS)?.rows {
                out.put(r.start, keep(&r));
            }
            c = z;
        }
        let u = lock(shared).unwritten(v, true);
        for r in u.ended.iter().chain(u.running.as_ref()) {
            if r.start >= first && r.start < b {
                out.put(r.start, keep(r));
            }
        }
        Ok(out)
    };
    let mut batteries = Vec::with_capacity(plan.batteries.len());
    for b in &plan.batteries {
        let mut l = Levels {
            capacity: b.capacity,
            from: b.from,
            until: b.until,
            ..Levels::default()
        };
        if let Some(v) = b.level {
            let last = |r: &StatRow| r.last.map(|x| x as f32);
            l.hours = hourly(v, early, to, &last)?;
            let mut before = newest_before(&dbs.stats, v, early)?.map(|(start, _, last)| (start, last));
            let u = lock(shared).unwritten(v, true);
            for r in u.ended.iter().chain(u.running.as_ref()) {
                if r.start < early && before.is_none_or(|x| x.0 <= r.start) {
                    before = Some((r.start, r.last));
                }
            }
            l.before = before.and_then(|x| x.1);
        }
        if let Some((v, empty)) = b.state {
            let mut c = early;
            while c < to {
                let z = (c + CHUNK).min(to);
                for (t, s) in history::read_raw_states(dbs, shared, v, (c, z - 1), history::MAX_POINTS, None)?
                {
                    // Changes only: a chunk starts with the state before it.
                    if l.states.last().is_none_or(|x| x.1 != (s == empty)) {
                        l.states.push((t, s == empty));
                    }
                }
                c = z;
            }
            newest(&mut l.states);
        }
        batteries.push((b.k, l.within()));
    }
    let (carbon, intensity) = match &plan.carbon {
        Some((device, v, seen)) => (
            Some((device.clone(), *seen)),
            hourly(*v, from, to, &|r: &StatRow| r.mean.map(|x| x as f32))?,
        ),
        None => (None, Series::default()),
    };
    // The 5-minute steps of each balance part, a day of rows at a time,
    // from an hour after the keep time begins (a row there may go any
    // moment) to the end of the hour that runs, within `steps`; the rows
    // as they are kept at `now` (`read_stats_at`), as the quarter hours'
    // are.
    let kept = (history::five_min_kept_from(now) + HOUR).max(from);
    let running_end = now - now.rem_euclid(HOUR) + HOUR;
    let spans: Vec<(i64, i64)> = steps
        .iter()
        .map(|&(a, b)| (a.max(kept), b.min(to).min(running_end)))
        .filter(|(a, b)| a < b)
        .collect();
    let mut steps = Vec::with_capacity(plan.steps.len());
    for s in &plan.steps {
        let inside = |t: i64| {
            spans.iter().any(|&(a, b)| t >= a && t < b)
                && s.from.is_none_or(|f| t >= f)
                && s.until.is_none_or(|u| t < u)
        };
        let mut hours: BTreeMap<i64, HourSteps> = BTreeMap::new();
        for (way, v) in s.values.iter().enumerate() {
            let Some(v) = *v else { continue };
            let u = lock(shared).unwritten(v, false);
            // The stored rows, each hour folded: its closed hours from what
            // the answers before kept (energy/closed.rs).
            let waiting = u.ended.iter().chain(u.running.as_ref()).map(|r| r.start);
            let folds = closed::folds(shared, (v, closed::Kind::Steps), &spans, (now, waiting), |runs| {
                let mut by: BTreeMap<i64, closed::Fold> = BTreeMap::new();
                for &(a, b) in runs {
                    let mut c = a;
                    while c < b {
                        let z = (c + 24 * HOUR).min(b);
                        for r in
                            history::read_stats_at(dbs, v, (c, z - 1), false, history::MAX_POINTS, now)?.rows
                        {
                            let f = by
                                .entry(roles::hour_of(r.start))
                                .or_insert(closed::Fold::Steps(closed::Steps::default()));
                            if let closed::Fold::Steps(x) = f {
                                x.put(&r);
                            }
                        }
                        c = z;
                    }
                }
                Ok(by)
            })?;
            for (hour, f) in folds {
                let closed::Fold::Steps(x) = f else { continue };
                for i in 0..STEPS_PER_HOUR {
                    let t = hour + i as i64 * STEP;
                    if x.rows & (1 << i) != 0 && inside(t) {
                        let read = x.read & (1 << i) != 0;
                        hours.entry(hour).or_default().put_step(way, i, x.wh[i], read);
                    }
                }
            }
            for r in u.ended.iter().chain(u.running.as_ref()) {
                if inside(r.start) {
                    hours.entry(roles::hour_of(r.start)).or_default().put(way, r);
                }
            }
        }
        let mut list: PartSteps = hours.into_iter().collect();
        if list.len() > MAX_STEP_HOURS {
            list.drain(..list.len() - MAX_STEP_HOURS);
        }
        steps.push((s.k, list));
    }
    // The mix the closed day before ended with.
    let day = tz.local_day(from);
    let mix_before = if super::periods::midnight(tz, day) == from {
        super::days::mix_end_of(&dbs.stats, &plan.home, day - 1)?
    } else {
        None
    };
    Ok(Read {
        batteries,
        carbon,
        intensity,
        steps,
        mix_before,
    })
}

// ------------------------------------------------------------------ a day's balance

/// One part's energy over a day (or a period) at what the home paid each
/// hour: its share from the sun, its cost, its cost at the grid's import
/// price, and its CO₂.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartPaid {
    pub device: String,
    pub part: String,
    pub wh: f64,
    pub sun_wh: f64,
    pub cost: f64,
    pub grid_cost: f64,
    pub co2_g: f64,
}

impl PartPaid {
    fn add(&mut self, o: &PartPaid) {
        self.wh += o.wh;
        self.sun_wh += o.sun_wh;
        self.cost += o.cost;
        self.grid_cost += o.grid_cost;
        self.co2_g += o.co2_g;
    }
}

/// [`PartPaid`]'s figures without its names: an answer keeps a part's by
/// its place among the parts it counts (days.rs, `DaySum`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Paid {
    pub wh: f64,
    pub sun_wh: f64,
    pub cost: f64,
    pub grid_cost: f64,
    pub co2_g: f64,
}

impl Paid {
    pub(super) fn of(p: &PartPaid) -> Paid {
        Paid {
            wh: p.wh,
            sun_wh: p.sun_wh,
            cost: p.cost,
            grid_cost: p.grid_cost,
            co2_g: p.co2_g,
        }
    }

    fn add(&mut self, o: &Paid) {
        self.wh += o.wh;
        self.sun_wh += o.sun_wh;
        self.cost += o.cost;
        self.grid_cost += o.grid_cost;
        self.co2_g += o.co2_g;
    }
}

/// A day's balance (or a running day's, or a period's summed), as a closed
/// day's document keeps it (`DayDoc.balance`): its streams and flows, the
/// sun's and the batteries' figures, CO₂ and the money the sun saved, what
/// reached the home, the batteries' losses, the mix they held at its start
/// and end (the next day starts from its end), and each charger part's
/// energy at what the home paid. `GET /energy` sums the days' alike, a
/// closed day's from its document, a running day's from its rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DayBalance {
    /// Where it begins, UTC ms.
    pub start: i64,
    pub streams: Step,
    pub split: Split,
    pub battery_home_sun: f64,
    pub battery_grid_sun: f64,
    pub battery_unknown: f64,
    /// The money the sun saved (0 without a price).
    pub saved: f64,
    /// The CO₂ of what was drawn, in grams, and the hours drawn with no
    /// intensity.
    pub co2_g: f64,
    pub hours_missing: u32,
    /// What reached the home: the sun in it, its cost at what the home paid
    /// and at the grid's import price, its CO₂.
    pub sun_in: f64,
    pub paid: f64,
    pub at_grid: f64,
    pub co2_in: f64,
    pub mix_start: Mix,
    pub mix_end: Mix,
    /// With a capacity for each battery: the losses of its spans (none
    /// where no span had both ends), whether a span was left out, and the
    /// change of what the batteries hold.
    pub spans_wh: Option<f64>,
    pub approximate: bool,
    pub stored_change: Option<f64>,
    /// What the losses took out of the mix, at most [`MAX_ROWS`].
    pub removed: Vec<Removed>,
    /// Each consumer and charger part with energy, its own, at what the
    /// home paid, at most [`MAX_PARTS`].
    pub parts: Vec<PartPaid>,
    /// Charged less discharged: a running day's by hour, at most
    /// [`MAX_ROWS`]; a closed day's at its start, one figure (see `add`).
    #[serde(skip)]
    pub moved: Vec<(i64, f64)>,
    /// What a Wh used at home cost each hour a part used energy, a running
    /// day's ([`per_wh`]), at most [`DAY_HOURS`].
    #[serde(skip)]
    pub hours: Vec<(i64, [f64; 4])>,
    /// Each step of the hours asked for a charging session, at most
    /// [`MAX_STEP_PAID`].
    #[serde(skip)]
    pub steps: Vec<StepPaid>,
}

/// The steps of a day's balance kept for a charging session at most: a
/// day's 25 hours of twelve.
pub const MAX_STEP_PAID: usize = 25 * STEPS_PER_HOUR;

/// A step of the home's balance as a charging session reads it: its start
/// and length, what a Wh used at home in it was made of and cost
/// ([`HourOut::share`]: its sun, its cost at what the home paid, at the
/// grid's import price, its CO₂), and whether its hour drew energy with no
/// carbon intensity.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StepPaid {
    pub start: i64,
    pub len: i64,
    pub per_wh: [f64; 4],
    pub missing: bool,
}

/// The steps of the home's balance over `(a, b)` for a charging session
/// ([`StepPaid`]), from the work of the days that hold it (`w`, its
/// balance read as the rollup reads it, [`rollup`]): each day worked out
/// as the answer works it out, the mix carried from the day before's
/// document. Without a grid part, each hour at its import price, nothing
/// from the sun and no CO₂ (`false`).
pub(super) fn session_steps(w: &Work, (a, b): (i64, i64)) -> (Vec<StepPaid>, bool) {
    let rp = RoleParts::of(&w.parts);
    let mut out = Vec::new();
    if rp.grid.is_empty() {
        let mut hour = roles::hour_of(a);
        while hour < b && out.len() < MAX_ROWS {
            let p = price_at(w, hour).unwrap_or(0.0) / 1000.0;
            out.push(StepPaid {
                start: hour,
                len: HOUR,
                per_wh: [0.0, p, p, 0.0],
                missing: false,
            });
            hour += HOUR;
        }
        return (out, false);
    }
    let st = Structure::of(&w.parts);
    let nesting = st.nesting();
    let p = Parts {
        rp: &rp,
        nesting: &nesting,
    };
    let mut mix = w.balance.mix_before;
    for (i, &day) in w.days.iter().enumerate() {
        let z = w.days.get(i + 1).copied().unwrap_or(w.to);
        let (ins, outs) = ins_outs(w, day, z, |_| false);
        let d = day_balance(w, &ins, &outs, &p, (day, z), mix, Some((a, b)));
        mix = Some(d.mix_end);
        let room = MAX_ROWS.saturating_sub(out.len());
        out.extend(d.steps.into_iter().take(room));
    }
    (out, true)
}

impl DayBalance {
    /// An empty sum that the days are added to, from `first`'s start and
    /// mix.
    pub(super) fn sum_from(first: &DayBalance) -> DayBalance {
        DayBalance {
            start: first.start,
            mix_start: first.mix_start,
            mix_end: first.mix_start,
            stored_change: Some(0.0),
            ..DayBalance::default()
        }
    }

    /// The next day's figures added (`next`, later than these).
    pub(super) fn add(&mut self, next: &DayBalance) {
        self.streams.add(&next.streams);
        self.split.add(&next.split);
        self.battery_home_sun += next.battery_home_sun;
        self.battery_grid_sun += next.battery_grid_sun;
        self.battery_unknown += next.battery_unknown;
        self.saved += next.saved;
        self.co2_g += next.co2_g;
        self.hours_missing += next.hours_missing;
        self.sun_in += next.sun_in;
        self.paid += next.paid;
        self.at_grid += next.at_grid;
        self.co2_in += next.co2_in;
        self.mix_end = next.mix_end;
        self.spans_wh = match (self.spans_wh, next.spans_wh) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        self.approximate |= next.approximate;
        self.stored_change = self.stored_change.zip(next.stored_change).map(|(a, b)| a + b);
        let room = MAX_ROWS.saturating_sub(self.removed.len());
        self.removed.extend(next.removed.iter().take(room).copied());
        for p in &next.parts {
            let n = self.parts.len();
            match self
                .parts
                .iter_mut()
                .find(|x| x.device == p.device && x.part == p.part)
            {
                Some(x) => x.add(p),
                None if n < MAX_PARTS => self.parts.push(p.clone()),
                None => {}
            }
        }
        if next.moved.is_empty() {
            if self.moved.len() < MAX_ROWS {
                self.moved
                    .push((next.start, next.streams.charged - next.streams.discharged));
            }
        } else {
            let room = MAX_ROWS.saturating_sub(self.moved.len());
            self.moved.extend(next.moved.iter().take(room).copied());
        }
    }
}

/// The balance's parts by role and their nesting within a role, as
/// `GET /energy` works them out (`RoleParts`, `Structure::nesting`).
struct Parts<'a, 'b> {
    rp: &'a RoleParts,
    nesting: &'a roles::RoleNesting<'b>,
}

impl Parts<'_, '_> {
    fn inside(&self, k: usize, hour: i64) -> bool {
        self.nesting.inside(k, hour)
    }
}

/// The hour's import price by the electricity tariff in force; none without
/// one.
fn price_at(w: &Work, hour: i64) -> Option<f64> {
    w.pricing.as_ref()?.at(hour).map(|(x, _)| x)
}

/// Puts each stream of `steps` to its hour's figure exactly: in proportion,
/// or evenly where the steps have none of it.
fn fit(steps: &mut [Step], hour: &Step) {
    let want = hour.values();
    let n = steps.len().max(1) as f64;
    for (i, target) in want.into_iter().enumerate() {
        let sum: f64 = steps.iter().filter_map(|s| s.values().get(i).copied()).sum();
        for s in steps.iter_mut() {
            if let Some(x) = s.fields().into_iter().nth(i) {
                *x = if sum > 0.0 { *x * target / sum } else { target / n };
            }
        }
    }
}

/// The home's streams in the hour at `hour`: the hour as a whole is
/// [`balance_hour`]'s, `GET /energy`'s and a closed day's one rule; by
/// 5-minute step where every stream with energy in the hour has steps that
/// hold it with a reading in each of the hour's steps inside the period,
/// and the steps place at least as much as the hour as a whole and bring the
/// home no more than its use and the timing threshold; else the hour as one
/// step. Each step's grid netted as the hour's is (`roles::grid_hour`), over
/// the parts with energy in the hour, and put to the hour's figures.
fn hour_in(
    w: &Work,
    ins: &[BTreeMap<i64, f64>],
    outs: &[BTreeMap<i64, f64>],
    p: &Parts,
    hour: i64,
) -> HourIn {
    let f = balance_hour(w, p.rp, p.nesting, hour, ins, outs, true);
    // In a flat, the building's sun it took is sun, not the grid's.
    let (shared, shared_price) = w.shared.hour(hour);
    let shared = shared.min(f.drawn).max(0.0);
    let whole = Step {
        drawn: f.drawn - shared,
        returned: f.returned,
        produced: f.produced + shared,
        charged: f.charged,
        discharged: f.discharged,
        from_car: f.from_car,
    };
    // One price for the hour, as `energy_cost` prices what was drawn: by
    // its quarter hours' prices where they price it, else the hour's.
    let price = price_at(w, hour).map(|p| match f.drawn {
        d if d > 0.0 => w.quarters.cost(f.by, hour, d, p).map_or(p, |c| c / (d / 1000.0)),
        _ => p,
    });
    let one = HourIn {
        start: hour,
        steps: vec![whole],
        price,
        intensity: w.balance.intensity_at(hour),
        shared,
        shared_price,
    };
    // A part inside a part of its own role this hour counts nothing.
    let at = |m: &[BTreeMap<i64, f64>], k: usize| {
        if p.inside(k, hour) {
            0.0
        } else {
            m.get(k).and_then(|x| x.get(&hour)).copied().unwrap_or(0.0)
        }
    };
    // The hour's steps inside the period, and each part's: none needed for
    // a part with nothing in the hour.
    let inside = (0..STEPS_PER_HOUR)
        .filter(|&i| hour + i as i64 * STEP < w.to)
        .fold(0u16, |m, i| m | 1 << i);
    let steps_of = |k: usize| -> Option<Option<&HourSteps>> {
        let (i, o) = (at(ins, k), at(outs, k));
        if i.abs() <= TOLERANCE_WH && o.abs() <= TOLERANCE_WH {
            return Some(None);
        }
        let s = w.balance.steps_of(k, hour)?;
        (s.holds(0, i, inside) && s.holds(1, o, inside)).then_some(Some(s))
    };
    let rp = p.rp;
    let of = |ks: &[usize]| ks.iter().map(|&k| steps_of(k)).collect::<Option<Vec<_>>>();
    let (Some(g), Some(solar), Some(battery), Some(chargers)) =
        (of(&rp.grid), of(&rp.solar), of(&rp.battery), of(&rp.chargers))
    else {
        return one;
    };
    if [&g, &solar, &battery, &chargers]
        .iter()
        .all(|l| l.iter().all(Option::is_none))
    {
        return one;
    }
    // The grid parts with energy in the hour, as the hour nets them.
    let grid: Vec<(f64, f64, Option<&HourSteps>)> = rp
        .grid
        .iter()
        .zip(&g)
        .map(|(&k, s)| (at(ins, k), at(outs, k), *s))
        .filter(|(d, r, _)| *d != 0.0 || *r != 0.0)
        .collect();
    let netted = !w.apart && grid.len() > 1;
    let each = |l: &[Option<&HourSteps>], i: usize, way: usize| -> f64 {
        l.iter().flatten().map(|s| s.at(way, i)).sum()
    };
    let mut steps: Vec<Step> = (0..STEPS_PER_HOUR)
        .map(|i| {
            let t = hour + i as i64 * STEP;
            let parts: Vec<GridPart> = grid
                .iter()
                .map(|&(hd, hr, s)| {
                    let (d, r) = s.map_or((0.0, 0.0), |s| (s.at(0, i), s.at(1, i)));
                    if netted {
                        GridPart {
                            drawn: hd,
                            returned: hr,
                            steps: Some(BTreeMap::from([(t, (d, r))])),
                        }
                    } else {
                        GridPart {
                            drawn: d,
                            returned: r,
                            steps: None,
                        }
                    }
                })
                .collect();
            let (drawn, returned, _) = roles::grid_hour(&parts, w.apart);
            let sun = w.shared.steps.get(&t).copied().unwrap_or(0.0).min(drawn).max(0.0);
            Step {
                drawn: drawn - sun,
                returned,
                produced: each(&solar, i, 1) + sun,
                charged: each(&battery, i, 0),
                discharged: each(&battery, i, 1),
                from_car: each(&chargers, i, 1),
            }
        })
        .collect();
    fit(&mut steps, &whole);
    // By step only where the steps place at least as much as the hour, and
    // bring the home no more than its use and the timing threshold.
    let unplaced = |s: &[Step]| s.iter().map(|x| split(x).unplaced()).sum::<f64>();
    let home = whole.home();
    let timing = (roles::TIMING_SHARE * home.abs()).max(roles::TIMING_WH);
    let into: f64 = steps.iter().map(|x| split(x).home_in()).sum();
    if unplaced(&steps) > unplaced(&one.steps) + 1e-6 || into > home.max(0.0) + timing {
        return one;
    }
    HourIn { steps, ..one }
}

/// The batteries' levels of the battery parts `ks`.
fn levels_of<'a>(w: &'a Work, ks: &[usize]) -> Vec<&'a Levels> {
    w.balance
        .batteries
        .iter()
        .filter(|(k, _)| ks.contains(k))
        .map(|(_, l)| l)
        .collect()
}

/// The balance of the hours from `a` to `z` (a day, or the part of it in
/// the period), from each part's energy into it (`ins`) and out of it
/// (`outs`), the mix starting at `mix` (the day before's end), else at what
/// the batteries held at `a`, of unknown origin; the batteries' losses
/// worked out over it ([`losses`]); each charger part's energy at what the
/// home paid. An hour at a time: nothing of an hour is kept once it is
/// counted but what a day without a capacity moved.
fn day_balance(
    w: &Work,
    ins: &[BTreeMap<i64, f64>],
    outs: &[BTreeMap<i64, f64>],
    p: &Parts,
    (a, z): (i64, i64),
    mix: Option<Mix>,
    keep: Option<(i64, i64)>,
) -> DayBalance {
    let until = z.min(w.now).max(a);
    let end = roles::hour_of(until.saturating_sub(1).max(a));
    let named: Vec<usize> =
        p.rp.battery
            .iter()
            .copied()
            .filter(|&k| !p.inside(k, end))
            .collect();
    let levels = levels_of(w, &named);
    let moved = |x: i64, y: i64| -> f64 {
        let range = |k: usize, m: Option<&BTreeMap<i64, f64>>| {
            m.map_or(0.0, |m| {
                m.range(super::span(x.max(a), y.min(z)))
                    .filter(|(h, _)| !p.inside(k, **h))
                    .map(|(_, e)| *e)
                    .sum::<f64>()
            })
        };
        p.rp.battery
            .iter()
            .map(|&k| range(k, ins.get(k)) - range(k, outs.get(k)))
            .sum()
    };
    let lost = losses(&levels, &moved, a, until, &[]);
    let with_capacity = !levels.is_empty() && levels.iter().all(|l| l.capacity.is_some());
    let start = mix.unwrap_or(Mix {
        unknown_wh: known_stored(&levels, a),
        ..Mix::default()
    });
    let mut d = DayBalance {
        start: a,
        mix_start: start,
        spans_wh: lost.spans_wh,
        approximate: with_capacity && lost.approximate,
        stored_change: lost.stored_change,
        ..DayBalance::default()
    };
    let mut bal = Balance::new(start, lost.each);
    bal.keep_steps = keep.is_some();
    // Each consumer and charger part, its own energy at what the home paid.
    let users: Vec<usize> = (0..w.parts.len())
        .filter(|&k| w.parts[k].0.role.uses())
        .take(MAX_PARTS)
        .collect();
    let mut paid: Vec<PartPaid> = users
        .iter()
        .map(|&k| PartPaid {
            device: w.parts[k].0.device.clone(),
            part: w.parts[k].0.part.clone(),
            ..PartPaid::default()
        })
        .collect();
    let all = p.rp.all();
    let has = |h: i64| {
        all.iter().filter(|&&k| !p.inside(k, h)).any(|&k| {
            ins.get(k).is_some_and(|m| m.contains_key(&h)) || outs.get(k).is_some_and(|m| m.contains_key(&h))
        })
    };
    let mut hour = first_hour(a);
    while hour < z {
        // An hour with no stream of the balance: its parts' energy from the
        // grid at the hour's price.
        let o = if has(hour) {
            let o = bal.hour(&hour_in(w, ins, outs, p, hour));
            d.streams.add(&o.streams);
            d.split.add(&o.split);
            d.battery_home_sun += o.battery_home_sun;
            d.battery_grid_sun += o.battery_grid_sun;
            d.battery_unknown += o.battery_unknown;
            // The sun used at home at the hour's import price, and what it
            // returned, straight away and through the battery by its solar
            // share, at the export price.
            let price = o.price.unwrap_or(0.0);
            d.saved += o.sun_in() / 1000.0 * price;
            if let Some(x) = export_price(w, hour) {
                d.saved += (o.split.sun_grid + o.battery_grid_sun) / 1000.0 * x;
            }
            match o.intensity {
                Some(i) => d.co2_g += o.streams.drawn / 1000.0 * i,
                None if o.streams.drawn > 0.0 => d.hours_missing += 1,
                None => {}
            }
            d.sun_in += o.sun_in();
            d.paid += o.cost_in;
            d.at_grid += o.split.home_in() / 1000.0 * price;
            d.co2_in += o.co2_in;
            if !with_capacity && d.moved.len() < MAX_ROWS {
                d.moved.push((hour, o.streams.charged - o.streams.discharged));
            }
            o
        } else {
            HourOut {
                start: hour,
                price: price_at(w, hour),
                intensity: w.balance.intensity_at(hour),
                ..HourOut::default()
            }
        };
        let f = per_wh(&o);
        let mut any = false;
        for (x, &k) in paid.iter_mut().zip(&users) {
            let e = ins.get(k).and_then(|m| m.get(&hour)).copied().unwrap_or(0.0);
            if e > 0.0 {
                any = true;
                x.wh += e;
                x.sun_wh += e * f[0];
                x.cost += e * f[1];
                x.grid_cost += e * f[2];
                x.co2_g += e * f[3];
            }
        }
        if any && d.hours.len() < DAY_HOURS {
            d.hours.push((hour, f));
        }
        // Each step of an hour within `keep`, for a charging session.
        if keep.is_some_and(|(x, y)| hour < y && hour + HOUR > x) {
            let missing = o.intensity.is_none() && o.streams.drawn > 0.0;
            let each: Vec<[f64; 4]> = if o.per_step.is_empty() {
                vec![f]
            } else {
                o.per_step.clone()
            };
            let len = HOUR / each.len().max(1) as i64;
            for (i, per_wh) in each.into_iter().enumerate() {
                if d.steps.len() < MAX_STEP_PAID {
                    d.steps.push(StepPaid {
                        start: hour + i as i64 * len,
                        len,
                        per_wh,
                        missing,
                    });
                }
            }
        }
        hour += HOUR;
    }
    let (mix_end, removed) = bal.finish();
    d.mix_end = mix_end;
    d.removed = removed.into_iter().take(MAX_ROWS).collect();
    d.parts = paid.into_iter().filter(|x| x.wh > 0.0).collect();
    if d.moved.is_empty() {
        d.moved.push((a, d.streams.charged - d.streams.discharged));
    }
    d
}

/// What a Wh used at home in the hour of `o` was made of and cost, by what
/// reached the home ([`HourOut::share`]): its sun (Wh), its cost at what
/// the home paid, at the grid's import price, and its CO₂ (g).
fn per_wh(o: &HourOut) -> [f64; 4] {
    let (sun, cost, co2) = o.share(1.0);
    [sun, cost, o.price.unwrap_or(0.0) / 1000.0, co2]
}

/// Reads what a home's balance needs for the rollup's days `span` into
/// `w.balance` (every part, the whole home), on the database thread at
/// `now`: the mix the day before ended with, for its first day, if that
/// day has its summary; none in a home without a grid part.
pub(super) fn rollup(
    core: &Core,
    dbs: &crate::db::Dbs,
    s: &Setup,
    w: &mut Work,
    span: (i64, i64),
    now: i64,
) -> Result<Option<Mix>, String> {
    let counted = s.counted();
    if !counted.iter().any(|c| c.role == Role::Grid) {
        return Ok(None);
    }
    let plan = plan_of(&lock(&core.model), &s.home, counted, &|_| true);
    let read = read_on(dbs, &core.history, &plan, &s.tz, span, &[span], now)?;
    let carry = read.mix_before;
    w.balance = read;
    Ok(carry)
}

/// Day `i`'s balance of the rollup's work `w` ([`rollup`]), its mix
/// starting where the day before's ended (`carry`, which then holds this
/// day's end); none in a home without a grid part.
pub(super) fn day_of(w: &Work, i: usize, carry: &mut Option<Mix>) -> Option<DayBalance> {
    let a = *w.days.get(i)?;
    let z = w.days.get(i + 1).copied().unwrap_or(w.to);
    let rp = RoleParts::of(&w.parts);
    if rp.grid.is_empty() {
        return None;
    }
    let st = Structure::of(&w.parts);
    let nesting = st.nesting();
    let (ins, outs) = ins_outs(w, a, z, |_| false);
    let p = Parts {
        rp: &rp,
        nesting: &nesting,
    };
    let d = day_balance(w, &ins, &outs, &p, (a, z), *carry, None);
    *carry = Some(d.mix_end);
    Some(d)
}

// ------------------------------------------------------------------ the capacity offered

/// How far back a battery's history is read for the capacity offered, days.
pub const OFFER_DAYS: i64 = 60;
/// The legs of full cycles the capacity offered is the median of, the
/// newest.
pub const MAX_LEGS: usize = 64;
/// A full cycle: the level from at most this percent ...
pub const CYCLE_LOW: f64 = 10.0;
/// ... to at least this one, and back.
pub const CYCLE_HIGH: f64 = 90.0;

/// One hour of a battery's history: the level at its end (percent), and
/// the energy charged and discharged in it (Wh).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LevelHour {
    pub start: i64,
    pub level: Option<f64>,
    pub charged: f64,
    pub discharged: f64,
}

/// The capacity a battery's history offers (Decision 24), in Wh: after its
/// first week with full cycles (the level from at most [`CYCLE_LOW`] to at
/// least [`CYCLE_HIGH`] and back, twice within [`WEEK`]), the median of the
/// energy moved per percent over each leg of each full cycle (the newest
/// [`MAX_LEGS`]) × 100; none before, nor where no leg moved energy. `hours`
/// oldest first.
pub fn offered(hours: &[LevelHour]) -> Option<f64> {
    // The latest hour at the bottom and at the top, each with the energy
    // moved into the battery up to its end.
    let mut low: Option<(i64, f64, f64)> = None;
    let mut high: Option<(i64, f64, f64)> = None;
    let mut moved = 0.0;
    // The charge leg waiting for its way back: its start and Wh per percent.
    let mut up: Option<(i64, f64)> = None;
    let mut legs: Vec<f64> = Vec::new();
    let mut cycles: Vec<(i64, i64)> = Vec::new();
    for h in hours {
        moved += h.charged - h.discharged;
        let Some(l) = h.level else { continue };
        let end = h.start + HOUR;
        if l <= CYCLE_LOW {
            if let (Some((_, hl, hm)), Some((s, per_up))) = (high, up) {
                let per = (hm - moved) / (hl - l);
                if per > 0.0 && per.is_finite() && per_up > 0.0 {
                    legs.push(per_up);
                    legs.push(per);
                    cycles.push((s, end));
                }
                up = None;
            }
            high = None;
            low = Some((end, l, moved));
        } else if l >= CYCLE_HIGH {
            if let Some((t, ll, lm)) = low {
                let per = (moved - lm) / (l - ll);
                up = per.is_finite().then_some((t, per));
                low = None;
            }
            high = Some((end, l, moved));
        }
    }
    let first = cycles.windows(2).any(|c| c[1].1 - c[0].0 <= WEEK);
    if !first {
        return None;
    }
    let n = legs.len();
    let mut l: Vec<f64> = legs.into_iter().skip(n.saturating_sub(MAX_LEGS)).collect();
    l.sort_by(f64::total_cmp);
    let m = l.len();
    let median = if m % 2 == 1 {
        *l.get(m / 2)?
    } else {
        (l.get((m / 2).checked_sub(1)?)? + l.get(m / 2)?) / 2.0
    };
    (median > 0.0).then_some(median * 100.0)
}

/// A battery part whose history the capacity offered is read from: the
/// part its settings are kept on, its level and its energy into it and out
/// of it.
#[derive(Debug, Clone)]
pub(super) struct OfferPlan {
    at: (String, String),
    level: i64,
    values: [Option<i64>; 2],
}

/// The battery parts of `home` that may be offered a capacity: those whose
/// device gives none (`energy_storage.capacity`), with a level.
pub(super) fn offer_plans(m: &Model, home: &str) -> Vec<OfferPlan> {
    let s = Setup::home(m, home);
    s.counted()
        .iter()
        .filter(|c| c.role == Role::Battery)
        .take(MAX_BATTERIES)
        .filter_map(|c| {
            let (dev, part) = c
                .counts
                .clone()
                .unwrap_or_else(|| (c.device.clone(), c.part.clone()));
            let key = |v: &str| {
                (
                    dev.clone(),
                    part.clone(),
                    "energy_storage".to_owned(),
                    v.to_owned(),
                )
            };
            let given = m
                .values
                .get(&key("capacity"))
                .and_then(|v| v.data.as_f64())
                .is_some_and(|x| x.is_finite() && x > 0.0);
            if given {
                return None;
            }
            let level = m.value_ids.get(&key("level")).copied()?;
            Some(OfferPlan {
                at: (dev, part),
                level,
                values: [c.value, c.out],
            })
        })
        .collect()
}

/// The capacity each battery part of `plans` is offered from its history
/// of the [`OFFER_DAYS`] before `now` ([`offered`]), by the part its
/// settings are kept on; on the database thread.
pub(super) fn offers_on(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<crate::history::History>,
    plans: &[OfferPlan],
    now: i64,
) -> Result<BTreeMap<(String, String), f64>, String> {
    let to = roles::hour_of(now) + HOUR;
    let from = to - OFFER_DAYS * DAY;
    let mut out = BTreeMap::new();
    for p in plans {
        let mut by: BTreeMap<i64, LevelHour> = BTreeMap::new();
        let mut each = |v: i64, f: &mut dyn FnMut(&mut LevelHour, &StatRow)| -> Result<(), String> {
            let rows = history::read_stats(dbs, v, from, to - 1, true, history::MAX_POINTS)?.rows;
            let u = lock(shared).unwritten(v, true);
            for r in rows.iter().chain(&u.ended).chain(u.running.as_ref()) {
                if r.start >= from && r.start < to {
                    let h = by.entry(r.start).or_insert(LevelHour {
                        start: r.start,
                        ..LevelHour::default()
                    });
                    f(h, r);
                }
            }
            Ok(())
        };
        each(p.level, &mut |h, r| h.level = r.last.or(h.level))?;
        if let Some(v) = p.values[0] {
            each(v, &mut |h, r| h.charged = r.sum.unwrap_or(0.0))?;
        }
        if let Some(v) = p.values[1] {
            each(v, &mut |h, r| h.discharged = r.sum.unwrap_or(0.0))?;
        }
        let hours: Vec<LevelHour> = by.into_values().collect();
        if let Some(x) = offered(&hours) {
            out.insert(p.at.clone(), x);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ the answer

/// The parts of `ks` the person may see, as `{device, part}`.
fn refs(w: &Work, ks: &[usize]) -> Vec<Json> {
    ks.iter()
        .map(|&k| &w.parts[k].0)
        .filter(|c| c.visible)
        .take(MAX_PARTS)
        .map(|c| json!({ "device": c.device, "part": c.part }))
        .collect()
}

/// Sets `key` of each entry of the answer's `list` to its figure.
fn put(v: &mut Json, list: &str, key: &str, figures: &[f64]) {
    if let Some(l) = v.get_mut(list).and_then(Json::as_array_mut) {
        for (x, e) in l.iter_mut().zip(figures) {
            x[key] = json!(round(*e, 1));
        }
    }
}

/// A ratio to 0–1, left out when its divisor is not above 0.
fn ratio(x: f64, of: f64) -> Option<Json> {
    (of > 0.0).then(|| json!(round((x / of).clamp(0.0, 1.0), 3)))
}

/// The energy of the parts `ks` into them (`way` 0) or out of them (1), each
/// hour a part is at the top of its role: over the period, each day and
/// each hour of `hours`, the hours of the rows (`m`) and the closed days'
/// documents (`sum`) together.
struct Totals {
    all: f64,
    days: Vec<f64>,
    hours: Vec<f64>,
}

fn totals(
    w: &Work,
    p: &Parts,
    sum: &Sum,
    hours: &[i64],
    ks: &[usize],
    m: &[BTreeMap<i64, f64>],
    way: usize,
) -> Totals {
    let mut t = Totals {
        all: 0.0,
        days: vec![0.0; w.days.len()],
        hours: vec![0.0; hours.len()],
    };
    let day_of = |h: i64| w.days.partition_point(|s| *s <= h).checked_sub(1);
    // The period's, each part's months first, in time order.
    let mut all = super::days::ByMonth::<1>::default();
    for &k in ks {
        let mut each: Vec<(i64, f64)> = Vec::new();
        for (&h, &e) in m.get(k).into_iter().flat_map(|x| x.range(w.from..w.to)) {
            if p.inside(k, h) {
                continue;
            }
            each.push((h, e));
            if let Some(j) = day_of(h) {
                t.days[j] += e;
            }
            if let Ok(j) = hours.binary_search(&h) {
                t.hours[j] += e;
            }
        }
        for (i, &day) in w.days.iter().enumerate() {
            let Some(f) = sum.day(i).and_then(|d| d.part(k)) else {
                continue;
            };
            if p.inside(k, day) {
                continue;
            }
            let e = if way == 0 { f.measured + f.estimated } else { f.out };
            each.push((day, e));
            t.days[i] += e;
        }
        each.sort_by_key(|x| x.0);
        for (h, e) in each {
            all.add(sum.month_of(day_of(h).unwrap_or(0)), [e]);
        }
        all.end();
    }
    [t.all] = all.sum();
    t
}

/// The home's balance of an answer, day by day: the days' sums, each
/// day's streams, what a Wh used at home cost each hour of the rows, and
/// each consumer and charger part's figures over the period by its place.
pub(super) struct Worked {
    all: DayBalance,
    day_streams: Vec<Step>,
    hours: Vec<(i64, [f64; 4])>,
    /// With a solar or battery part: the parts' energy is priced at what the
    /// home paid each hour.
    pays: bool,
    /// By place, at most [`MAX_PARTS`] of them, as [`DayBalance::parts`].
    paid: Vec<Option<Paid>>,
}

impl Worked {
    /// The energy that reached the home: the sun in it, its cost at what
    /// the home paid and at the grid's import price, while the parts'
    /// energy is priced at what the home paid.
    pub(super) fn home(&self) -> Option<(f64, f64, f64)> {
        self.pays
            .then_some((self.all.sun_in, self.all.paid, self.all.at_grid))
    }

    /// The part at place `k`'s energy `e` in the slot at `t` (a running
    /// hour, or a closed day's start, its figures from its document) at
    /// what the home paid: its sun, its cost and its cost at the grid's
    /// import price; none while the parts' energy is not priced so, or for
    /// an hour without a figure.
    pub(super) fn priced(
        &self,
        w: &Work,
        sum: &Sum,
        k: usize,
        (t, e): (i64, f64),
        closed: bool,
    ) -> Option<(f64, f64, f64)> {
        if !self.pays {
            return None;
        }
        if closed {
            let i = w.days.binary_search(&t).ok()?;
            let x = sum.day(i)?.paid(k)?;
            return Some((x.sun_wh, x.cost, x.grid_cost));
        }
        let i = self.hours.binary_search_by_key(&t, |(h, _)| *h).ok()?;
        let f = self.hours.get(i)?.1;
        Some((e * f[0], e * f[1], e * f[2]))
    }
}

/// The home's balance of the answer of `w`, day by day, the mix carried: a
/// closed day's from its document (`sum`), a running day's from its rows
/// (`ins`, `outs`). None for one device, in a home with no grid part, and
/// for someone who may see none (Decision 25).
pub(super) fn work_out(
    w: &Work,
    (ins, outs): Ways<'_>,
    sum: &Sum,
    rp: &RoleParts,
    nesting: &roles::RoleNesting<'_>,
) -> Option<Worked> {
    if w.one_device || !rp.grid.iter().any(|&k| w.parts[k].0.visible) {
        return None;
    }
    let p = Parts { rp, nesting };
    let pays = !rp.solar.is_empty() || !rp.battery.is_empty() || !w.shared.hours.is_empty();
    let mut mix = w.balance.mix_before;
    let mut day_streams = vec![Step::default(); w.days.len()];
    let mut hours = Vec::new();
    let mut all: Option<DayBalance> = None;
    // Each part's figures summed by its place, oldest day first; at most
    // MAX_PARTS parts, the first met. A month at a time (days.rs,
    // `ByMonth`): the days' sums of a month, then the months'.
    let mut paid: Vec<Option<Paid>> = vec![None; w.parts.len()];
    let mut month: Option<(i64, DayBalance)> = None;
    let mut month_paid: Vec<Option<Paid>> = vec![None; w.parts.len()];
    let mut named = 0;
    let mut add_paid =
        |paid: &mut Vec<Option<Paid>>, month_paid: &mut Vec<Option<Paid>>, k: usize, x: &Paid| {
            match paid.get_mut(k) {
                Some(Some(_)) => {}
                Some(slot) if named < MAX_PARTS => {
                    *slot = Some(Paid::default());
                    named += 1;
                }
                _ => return,
            }
            month_paid[k].get_or_insert_default().add(x);
        };
    let end_month = |month: &mut Option<(i64, DayBalance)>,
                     month_paid: &mut Vec<Option<Paid>>,
                     all: &mut Option<DayBalance>,
                     paid: &mut Vec<Option<Paid>>| {
        if let Some((_, b)) = month.take() {
            all.get_or_insert_with(|| DayBalance::sum_from(&b)).add(&b);
        }
        for (s, x) in paid.iter_mut().zip(month_paid.iter_mut()) {
            if let (Some(s), Some(x)) = (s.as_mut(), x.take()) {
                s.add(&x);
            }
        }
    };
    for (i, slot) in day_streams.iter_mut().enumerate() {
        let d = match sum.day(i) {
            // A day of a month held at its first day's place.
            None if sum.holds(i) => continue,
            Some(x) => match &x.balance {
                Some(b) => {
                    for (k, x) in x.paid_parts() {
                        add_paid(&mut paid, &mut month_paid, k, x);
                    }
                    b.clone()
                }
                None => continue,
            },
            None => {
                let a = w.days[i].max(w.from);
                let z = w.days.get(i + 1).copied().unwrap_or(w.to).min(w.to);
                let mut d = day_balance(w, ins, outs, &p, (a, z), mix, None);
                // Its parts by place: a name's first consumer or charger.
                for x in std::mem::take(&mut d.parts) {
                    let k = (0..w.parts.len()).find(|&k| {
                        let c = &w.parts[k].0;
                        c.role.uses() && c.device == x.device && c.part == x.part
                    });
                    if let Some(k) = k {
                        add_paid(&mut paid, &mut month_paid, k, &Paid::of(&x));
                    }
                }
                d
            }
        };
        mix = Some(d.mix_end);
        *slot = d.streams;
        if pays {
            let room = MAX_ROWS.saturating_sub(hours.len());
            hours.extend(d.hours.iter().take(room).copied());
        }
        let m = sum.month_of(i);
        if month.as_ref().is_some_and(|(at, _)| *at != m) {
            end_month(&mut month, &mut month_paid, &mut all, &mut paid);
        }
        month
            .get_or_insert_with(|| (m, DayBalance::sum_from(&d)))
            .1
            .add(&d);
    }
    end_month(&mut month, &mut month_paid, &mut all, &mut paid);
    Some(Worked {
        all: all.unwrap_or_default(),
        day_streams,
        hours,
        pays,
        paid,
    })
}

/// Each part's energy by hour into it and out of it, a part by its place.
type Ways<'a> = (&'a [BTreeMap<i64, f64>], &'a [BTreeMap<i64, f64>]);

/// Puts the home's balance into the answer `v` (`EnergyUse`'s `solar`,
/// `battery`, `chargers`, `flows`, `ratios`, `co2`, `home.unplaced_wh` and
/// `rest.reason` when meters disagree, and each day's and hour's
/// `produced_wh`, `charged_wh`, `discharged_wh` and `home_wh`), from each
/// part's energy each hour of the rows into it (`ins`) and out of it
/// (`outs`), as `w.parts` are ordered, and the closed days' documents
/// (`sum`), each role's top-level parts alone (`nesting`). With a grid
/// part, for someone who may see one: the whole home's, day by day, a
/// closed day's from its document, a running day's step by step from its
/// rows, the mix carried from day to day. In a home with none: what the
/// solar and battery parts the person may see produced, charged and
/// discharged. Never for one device.
pub(super) fn fill(
    w: &Work,
    (ins, outs): Ways<'_>,
    (sum, worked): (&Sum, Option<&Worked>),
    rp: &RoleParts,
    nesting: &roles::RoleNesting<'_>,
    hours: &[i64],
    v: &mut Json,
) {
    if w.one_device {
        return;
    }
    let p = Parts { rp, nesting };
    // The parts named: those the person may see at the top of their role
    // in the period's last hour that has begun.
    let end = roles::hour_of(w.to.min(w.now + 1).saturating_sub(1).max(w.from));
    let seen = |ks: &[usize]| -> Vec<usize> {
        ks.iter()
            .copied()
            .filter(|&k| w.parts[k].0.visible && !p.inside(k, end))
            .collect()
    };
    if v.get("home").is_some() {
        // The home's use each day and hour, as `measured_wh` counts it.
        for list in ["days", "hours"] {
            if let Some(l) = v.get_mut(list).and_then(Json::as_array_mut) {
                for x in l {
                    x["home_wh"] = x["measured_wh"].clone();
                }
            }
        }
    }
    let total = |ks: &[usize], m: &[BTreeMap<i64, f64>], way: usize| totals(w, &p, sum, hours, ks, m, way);
    let by_day = |v: &mut Json, key: &str, t: &Totals| {
        put(v, "days", key, &t.days);
        put(v, "hours", key, &t.hours);
    };
    if rp.grid.is_empty() {
        // No balance: each for someone who may see its parts, theirs alone.
        let (solar, battery) = (seen(&rp.solar), seen(&rp.battery));
        if !solar.is_empty() {
            let t = total(&solar, outs, 1);
            v["solar"] = json!({ "produced_wh": round(t.all, 1), "parts": refs(w, &solar) });
            by_day(v, "produced_wh", &t);
        }
        if !battery.is_empty() {
            let (c, d) = (total(&battery, ins, 0), total(&battery, outs, 1));
            v["battery"] = json!({
                "charged_wh": round(c.all, 1),
                "discharged_wh": round(d.all, 1),
                "parts": refs(w, &battery),
            });
            by_day(v, "charged_wh", &c);
            by_day(v, "discharged_wh", &d);
        }
        return;
    }
    // Decision 25: the whole home's figures for someone who may see a grid
    // part, none for anyone else.
    let Some(worked) = worked else { return };
    let all = &worked.all;
    let day_streams = &worked.day_streams;
    let (streams, split_sum) = (all.streams, all.split);
    let named_batteries: Vec<usize> = rp
        .battery
        .iter()
        .copied()
        .filter(|&k| !p.inside(k, end))
        .collect();
    let levels = levels_of(w, &named_batteries);
    let until = w.to.min(w.now).max(w.from);
    let with_capacity = !levels.is_empty() && levels.iter().all(|l| l.capacity.is_some());
    // The period's losses: with a capacity the days' spans', given for a
    // day or longer; without, between two moments at the same level at
    // least a week apart, by what the days moved.
    let lost = if with_capacity {
        Losses {
            wh: all.spans_wh.filter(|_| until - w.from >= LOSSES_SPAN),
            approximate: all.approximate,
            stored_change: all.stored_change,
            span: (w.from, until),
            ..Losses::default()
        }
    } else {
        let moved = |x: i64, y: i64| -> f64 {
            all.moved
                .iter()
                .filter(|(t, _)| *t >= x && *t < y)
                .map(|(_, e)| e)
                .sum()
        };
        // Its day ends: each day's midnight, and the period's end where it
        // is one.
        let ends: Vec<i64> = w
            .days
            .iter()
            .copied()
            .chain(Some(w.to).filter(|t| *t <= until))
            .collect();
        losses(&levels, &moved, w.from, until, &ends)
    };
    let used = split_sum.sun_home + all.battery_home_sun;
    let priced = w.pricing.is_some();
    let carbon = w.balance.carbon.as_ref();
    v["flows"] = split_sum
        .flows()
        .into_iter()
        .filter(|(_, _, x)| round(*x, 1) > 0.0)
        .map(|(from, to, x)| json!({ "from": from, "to": to, "wh": round(x, 1) }))
        .collect();
    // What no source covered, said; above timing, the meters disagree,
    // unless the rest says the estimates or a missing source already.
    let unplaced = split_sum.unplaced();
    if round(unplaced, 1) > 0.0 {
        v["home"]["unplaced_wh"] = json!(round(unplaced, 1));
        let home = streams.home();
        let timing = (roles::TIMING_SHARE * home.abs()).max(roles::TIMING_WH);
        let kept = v["rest"]["reason"]
            .as_str()
            .is_some_and(|r| r != roles::Reason::Timing.as_str());
        // Returned with no solar and no battery part: a source is missing.
        let why = if streams.returned > 0.0 && rp.solar.is_empty() && rp.battery.is_empty() {
            roles::Reason::MissingSource
        } else {
            roles::Reason::MetersDisagree
        };
        if unplaced > timing && !kept && v.get("rest").is_some() {
            v["rest"]["reason"] = json!(why.as_str());
        }
    }
    let day_figures = |f: &dyn Fn(&Step) -> f64| day_streams.iter().map(f).collect::<Vec<f64>>();
    let hour_figures = |ks: &[usize], m: &[BTreeMap<i64, f64>], way: usize| total(ks, m, way).hours;
    if !rp.solar.is_empty() {
        let mut s = json!({
            "produced_wh": round(streams.produced, 1),
            "direct_wh": round(split_sum.sun_home, 1),
            "to_battery_wh": round(split_sum.sun_battery, 1),
            "returned_wh": round(split_sum.sun_grid, 1),
            "used_wh": round(used, 1),
            "parts": refs(w, &seen(&rp.solar)),
        });
        if priced {
            s["saved"] = json!(round(all.saved, 4));
        }
        v["solar"] = s;
        let home = streams.home();
        let mut ratios = serde_json::Map::new();
        for (k, x) in [
            ("self_sufficiency", ratio(used, home)),
            ("self_sufficiency_gross", ratio(home - streams.drawn, home)),
            (
                "self_consumption",
                ratio(
                    streams.produced - split_sum.sun_grid - all.battery_grid_sun,
                    streams.produced,
                ),
            ),
        ] {
            if let Some(x) = x {
                ratios.insert(k.to_owned(), x);
            }
        }
        v["ratios"] = Json::Object(ratios);
        put(v, "days", "produced_wh", &day_figures(&|s| s.produced));
        put(v, "hours", "produced_wh", &hour_figures(&rp.solar, outs, 1));
    } else if !w.shared.hours.is_empty() {
        // A flat with the building's sun and none of its own: its share of
        // home use met by that sun.
        let home = streams.home();
        let mut ratios = serde_json::Map::new();
        for (k, x) in [
            ("self_sufficiency", ratio(used, home)),
            ("self_sufficiency_gross", ratio(home - streams.drawn, home)),
        ] {
            if let Some(x) = x {
                ratios.insert(k.to_owned(), x);
            }
        }
        v["ratios"] = Json::Object(ratios);
    }
    if !rp.battery.is_empty() {
        let mut b = json!({
            "charged_wh": round(streams.charged, 1),
            "discharged_wh": round(streams.discharged, 1),
            "from_sun_wh": round(split_sum.sun_battery, 1),
            "from_grid_wh": round(split_sum.grid_battery, 1),
            "to_home_wh": round(split_sum.battery_home, 1),
            "to_grid_wh": round(split_sum.battery_grid, 1),
            "parts": refs(w, &seen(&rp.battery)),
        });
        if let Some(l) = level(&levels, w.from) {
            b["level_start"] = json!(round(l.clamp(0.0, 100.0), 1));
        }
        if let Some(l) = level(&levels, until) {
            b["level_end"] = json!(round(l.clamp(0.0, 100.0), 1));
        }
        if levels.len() == named_batteries.len()
            && let Some(c) = capacity(&levels, until)
        {
            b["capacity_wh"] = json!(round(c, 1));
            if let Some(s) = lost.stored_change {
                b["stored_change_wh"] = json!(round(s, 1));
            }
        }
        if let Some(l) = lost.wh {
            b["losses_wh"] = json!(round(l, 1));
            b["losses_approximate"] = json!(lost.approximate);
            // What the mix lost within the losses' span: their cost and CO₂.
            let (a, z) = lost.span;
            let within = || all.removed.iter().filter(|r| r.at > a && r.at <= z);
            if priced {
                b["losses_cost"] = json!(round(within().map(|r| r.cost).sum::<f64>(), 4));
            }
            if carbon.is_some() {
                b["losses_co2_g"] = json!(round(within().map(|r| r.co2_g).sum::<f64>(), 1));
            }
        }
        // The mix at the end, while it holds something of known origin.
        let mix_end = all.mix_end;
        if mix_end.known() > TOLERANCE_WH
            && let Some(share) = mix_end.solar_share()
        {
            let mut mix = json!({ "solar_share": round(share, 3) });
            if let Some(c) = mix_end.cost_per_kwh().filter(|_| priced) {
                mix["cost_per_kwh"] = json!(round(c, 4));
            }
            if let Some(c) = mix_end.co2_per_kwh().filter(|_| carbon.is_some()) {
                mix["co2_g_per_kwh"] = json!(round(c, 1));
            }
            b["mix"] = mix;
        }
        v["battery"] = b;
        put(v, "days", "charged_wh", &day_figures(&|s| s.charged));
        put(v, "days", "discharged_wh", &day_figures(&|s| s.discharged));
        put(v, "hours", "charged_wh", &hour_figures(&rp.battery, ins, 0));
        put(v, "hours", "discharged_wh", &hour_figures(&rp.battery, outs, 1));
    }
    let chargers: Vec<usize> = seen(&rp.chargers).into_iter().take(MAX_CHARGERS).collect();
    if !chargers.is_empty() {
        v["chargers"] = chargers
            .iter()
            .map(|&k| {
                let c = &w.parts[k].0;
                let f = worked.paid.get(k).copied().flatten().unwrap_or_default();
                let mut x = json!({ "device": c.device, "part": c.part, "wh": round(f.wh, 1) });
                let back = total(&[k], outs, 1).all;
                if back > 0.0 {
                    x["returned_wh"] = json!(round(back, 1));
                }
                if !rp.solar.is_empty()
                    && let Some(s) = ratio(f.sun_wh, f.wh)
                {
                    x["solar_share"] = s;
                }
                if priced {
                    x["cost"] = json!(round(f.cost, 4));
                }
                if carbon.is_some() {
                    x["co2_g"] = json!(round(f.co2_g.max(0.0), 1));
                }
                x
            })
            .collect();
    }
    // The device that gave the intensity only for someone who may see it.
    if let Some((source, seen)) = carbon {
        let mut c = json!({ "g": round(all.co2_g.max(0.0), 1), "hours_missing": all.hours_missing });
        if *seen {
            c["source"] = json!(source);
        }
        v["co2"] = c;
    }
}

#[cfg(test)]
#[path = "tests_balance.rs"]
mod tests;
