//! Helpers: things of the home's own with no device behind them
//! (architecture.md, "Virtual devices" and "Derived values"). They live in
//! the core as the devices of a module named `helpers` that has no process.
//!
//! - Set by people and rules: a switch, a choice, a number, a timer, a text,
//!   a date or time, a button, a counter.
//! - Several devices' parts of one kind (lamps, plugs and switches, blinds,
//!   fans) shown and commanded as one: a group.
//! - Worked out by the core: a weekly schedule; the sum, average, minimum
//!   or maximum of values of one quantity; a threshold; energy from a power
//!   value; a meter that counts again from zero each period; a formula in
//!   the rules' typed expressions; how long a value was in a state over a
//!   stretch of time, and a figure of a number's readings over one
//!   (`stretch.rs`); whether today and tomorrow are workdays (`workday.rs`).
//! - A load: something HomeSM cannot see that draws its power all the time
//!   (a fridge), counted as estimated energy (energy/constant.rs); its part
//!   has no capability.
//!
//! A helper's settings are kept in `home.db` (`helper`), as a document with
//! a format number; its values are values like any other. Worked-out
//! helpers follow their inputs when those change, and never poll; one task
//! wakes for timers, schedules and meter periods exactly when they are due.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::{
    DAY, HOUR, format_duration, format_rfc3339, now_ms, parse_duration, parse_rfc3339, parse_time_of_day,
};
use homesm_base::{Cause, Data, Quality};
use homesm_protocol as proto;
use homesm_rules::{Formula, Gives};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::energy::surplus;
use crate::events::Topic;
use crate::hours::day_index;
use crate::model::{DeviceRec, ValueKey, ValueNames};
use crate::ops::Op;

pub mod alarm;
pub mod stretch;
pub mod workday;

pub const MODULE: &str = "helpers";
/// Helpers per home.
pub const MAX_HELPERS: usize = 200;
/// The format of a helper's stored settings. Raised by a change that an
/// older core would misunderstand; settings stored before formats were
/// written are format 1.
pub const FORMAT: u64 = 1;
/// Helpers worked out from helpers that are worked out from others: at most
/// this deep, so that a mistake cannot loop.
const MAX_DEPTH: usize = 8;
/// The longest a timer runs.
const MAX_TIMER_MS: i64 = 7 * DAY;
/// The longest text a text helper holds, in characters; and its default.
const MAX_TEXT: u32 = 255;
/// Members of one group.
const MAX_MEMBERS: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
}

impl Input {
    fn key(&self) -> ValueNames {
        (
            self.device.clone(),
            self.part.clone(),
            self.capability.clone(),
            self.value.clone(),
        )
    }
}

/// A device part in a group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub device: String,
    pub part: String,
}

/// A schedule's periods on the days of one day type: on a day that type
/// holds for the home, the most specific type first, they replace the
/// schedule's own; empty, the schedule is off that day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub day_type: homesm_rules::DayType,
    pub weekly: Vec<Period>,
}

/// A schedule's variants, at most one per day type.
pub const MAX_VARIANTS: usize = 7;

/// A schedule's period: the weekly periods of hours.rs.
pub use crate::hours::Period;

/// `HelperSettings` of the API.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly: Option<Vec<Period>>,
    /// schedule: periods of its own per day type (rules.md, "Day types").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variants: Option<Vec<Variant>>,
    /// calendar_schedule: the calendars whose events it follows, the tags
    /// and words they need, and the numbers it holds in place of on and off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendars: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<crate::calendar_rules::ScheduleValues>,
    /// calendar_schedule: the person who saved it last, whose level its
    /// calendars are read at; set by the core alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<Input>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hysteresis: Option<f64>,
    /// load: the power it draws all the time, in watts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<Member>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<Json>,
    /// state_time: the states it counts (`true`, `false`, or options).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<Vec<String>>,
    /// statistics: mean, median, min, max, spread or change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statistic: Option<String>,
    /// workday: the country (ISO 3166-1) and region whose public holidays
    /// count, the working days of the week, days taken off and days worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdays: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_off: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_on: Option<Vec<String>>,
    /// alarm: the person it is for, the time on each weekday, the day types
    /// it skips, how much earlier for an early event (null: never), the
    /// minutes of `ahead`, of a snooze and of ringing unanswered, and
    /// whether its person is notified (`alarm.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<alarm::Times>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<Vec<homesm_rules::DayType>>,
    #[serde(
        default,
        deserialize_with = "alarm::some_or_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub early: Option<Option<alarm::Early>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snooze: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring_for: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,
    /// surplus: the loads it switches in their order, the batteries' level
    /// below which their charge is not surplus, the watts kept back and the
    /// seconds a surplus or a shortage must last (energy/surplus.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loads: Option<Vec<surplus::Load>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<u32>,
}

impl Settings {
    fn inputs(&self) -> &[Input] {
        self.inputs.as_deref().unwrap_or(&[])
    }
    fn members(&self) -> &[Member] {
        self.members.as_deref().unwrap_or(&[])
    }
    /// The value a date and time helper has: `date`, `time` or `at`.
    fn date_value(&self) -> &'static str {
        match self.holds.as_deref() {
            Some("date") => "date",
            Some("time") => "time",
            _ => "at",
        }
    }
}

/// A helper's settings as `home.db` keeps them.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default = "first_format")]
    format: u64,
    #[serde(flatten)]
    settings: Settings,
}

fn first_format() -> u64 {
    1
}

/// Every helper's settings and what the core keeps for them.
#[derive(Default)]
pub struct Helpers {
    pub settings: HashMap<String, Settings>,
    /// Formulas, checked, by helper.
    formulas: HashMap<String, Formula>,
    /// A meter's period and its reading at the start of the period.
    meters: HashMap<String, (i64, f64)>,
    /// An energy-from-power helper's totals as shown, to 0.1 Wh, and what
    /// each counted beyond that, carried to its next step: into the part
    /// (`imported`) and out of it (`exported`).
    carried: HashMap<String, [(f64, f64); 2]>,
    /// Which helpers each value feeds.
    deps: HashMap<ValueNames, Vec<String>>,
    /// Which groups each device part is in.
    part_deps: HashMap<(String, String), Vec<String>>,
    /// Which formulas count each capability's value.
    count_deps: HashMap<(String, String), Vec<String>>,
    /// What helpers over a stretch of time keep of it, and when each
    /// changes next by itself.
    trackers: HashMap<String, stretch::Tracker>,
    /// Each wake-up alarm as it runs: ringing, snoozed, its next ring.
    pub(crate) alarms: HashMap<String, alarm::Run>,
    /// Each surplus manager's state, and the parts whose readings it follows.
    pub(crate) surplus: HashMap<String, surplus::State>,
    pub(crate) surplus_parts: surplus::Watched,
    pub(crate) due: HashMap<String, i64>,
    depth: AtomicUsize,
}

impl Helpers {
    fn rebuild_deps(&mut self) {
        self.deps.clear();
        self.part_deps.clear();
        self.count_deps.clear();
        for (id, s) in &self.settings {
            for i in s.inputs() {
                self.deps.entry(i.key()).or_default().push(id.clone());
            }
            for m in s.members() {
                self.part_deps
                    .entry((m.device.clone(), m.part.clone()))
                    .or_default()
                    .push(id.clone());
            }
        }
        for (id, f) in &self.formulas {
            for k in f.values() {
                self.deps.entry(k).or_default().push(id.clone());
            }
            for k in f.counted() {
                self.count_deps.entry(k).or_default().push(id.clone());
            }
        }
    }

    /// The devices a helper is worked out from or commands.
    fn sources(&self, id: &str, s: &Settings) -> Vec<String> {
        let mut out: Vec<String> = s.inputs().iter().map(|i| i.device.clone()).collect();
        out.extend(s.members().iter().map(|m| m.device.clone()));
        if let Some(f) = self.formulas.get(id) {
            out.extend(f.values().into_iter().map(|k| k.0));
        }
        out
    }
}

/// The members of a group helper, for the command path.
pub fn members(core: &Core, device: &str) -> Option<Vec<(String, String)>> {
    let h = lock(&core.helpers);
    let s = h.settings.get(device).filter(|s| s.kind == "group")?;
    Some(
        s.members()
            .iter()
            .map(|m| (m.device.clone(), m.part.clone()))
            .collect(),
    )
}

// ------------------------------------------------------------------ checking settings

fn invalid(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::invalid(field, msg)
}

/// What a group of each kind may offer, if every member has it.
pub(crate) fn group_caps(of: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    // (the member kinds that fit, the capabilities it may have)
    Some(match of {
        "light" => (&["light"], &["onoff", "level", "color_temperature", "color"]),
        "switch" => (&["plug", "switch"], &["onoff"]),
        "cover" => (&["blind", "curtain", "shutter"], &["window_covering"]),
        "fan" => (&["fan"], &["onoff", "fan"]),
        _ => return None,
    })
}

fn whole(x: Option<f64>) -> bool {
    x.is_none_or(|v| v.fract() == 0.0)
}

/// What a helper's part offers, and its formula when it has one.
type Checked = Result<(Vec<proto::PartCapability>, Option<Formula>), ApiError>;

/// Checks settings and says what the helper's part offers. A formula is
/// checked too, and given back.
/// Checks a helper's settings within its home: the devices it reads or
/// groups are that home's.
fn check(core: &Arc<Core>, home: &str, s: &Settings, own_id: Option<&str>) -> Checked {
    let cat = Catalogue::get();
    let simple = |c: &str| -> Checked { Ok((vec![proto::PartCapability::new(c)], None)) };
    let with =
        |c: &str, v: &str| -> Checked { Ok((vec![proto::PartCapability::new(c).with_values(&[v])], None)) };
    match s.kind.as_str() {
        "toggle" => simple("onoff"),
        "choice" => {
            let o = s.options.clone().unwrap_or_default();
            let valid = |x: &String| {
                (1..=32).contains(&x.len())
                    && x.starts_with(|c: char| c.is_ascii_lowercase())
                    && x.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            };
            if !(2..=20).contains(&o.len()) || !o.iter().all(valid) {
                return Err(invalid(
                    "/options",
                    "2 to 20 options, each lower-case letters, digits and underscores",
                ));
            }
            let limits = proto::Limits::new().options(o);
            Ok((
                vec![proto::PartCapability::new("choice").with_limit("option", limits)],
                None,
            ))
        }
        "number" | "counter" => {
            let counter = s.kind == "counter";
            if let (Some(a), Some(b)) = (s.min, s.max)
                && a >= b
            {
                return Err(invalid("/max", "must be above the minimum"));
            }
            if s.step.is_some_and(|x| x <= 0.0) {
                return Err(invalid("/step", "must be above zero"));
            }
            if let Some(i) = s.initial
                && (s.min.is_some_and(|m| i < m) || s.max.is_some_and(|m| i > m))
            {
                return Err(invalid("/initial", "must be between the minimum and the maximum"));
            }
            if counter {
                for (f, x) in [
                    ("/min", s.min),
                    ("/max", s.max),
                    ("/step", s.step),
                    ("/initial", s.initial),
                ] {
                    if !whole(x) {
                        return Err(invalid(f, "a counter counts in whole numbers"));
                    }
                }
            }
            let (cap, value) = if counter {
                ("counter", "count")
            } else {
                ("number", "value")
            };
            let limits = proto::Limits::new().min(s.min).max(s.max).step(s.step);
            Ok((
                vec![proto::PartCapability::new(cap).with_limit(value, limits)],
                None,
            ))
        }
        "timer" => {
            if let Some(d) = &s.duration {
                let ms = parse_duration(d).ok_or_else(|| invalid("/duration", "a duration such as PT10M"))?;
                if ms <= 0 || ms > MAX_TIMER_MS {
                    return Err(invalid("/duration", "between a second and seven days"));
                }
            }
            Ok((
                vec![proto::PartCapability::new("timer").with_values(&["ends_at", "remaining"])],
                None,
            ))
        }
        "text" => {
            let n = s.max_length.unwrap_or(MAX_TEXT);
            if !(1..=MAX_TEXT).contains(&n) {
                return Err(invalid("/max_length", "1 to 255 characters"));
            }
            let limits = proto::Limits::new().max(f64::from(n));
            Ok((
                vec![proto::PartCapability::new("text").with_limit("text", limits)],
                None,
            ))
        }
        "date_time" => {
            if !matches!(s.holds.as_deref(), Some("date" | "time" | "date_time")) {
                return Err(invalid("/holds", "date, time or date_time"));
            }
            with("date_time", s.date_value())
        }
        "button" => with("push_button", "last_pressed"),
        "schedule" => {
            let w = s.weekly.clone().unwrap_or_default();
            if w.is_empty() || w.len() > 50 {
                return Err(invalid("/weekly", "1 to 50 periods"));
            }
            check_periods(&w, "/weekly")?;
            let variants = s.variants.clone().unwrap_or_default();
            if variants.len() > MAX_VARIANTS {
                return Err(invalid("/variants", "at most 7, one per day type"));
            }
            for (i, v) in variants.iter().enumerate() {
                if variants[..i].iter().any(|x| x.day_type == v.day_type) {
                    return Err(invalid(
                        &format!("/variants/{i}/day_type"),
                        "one variant per day type",
                    ));
                }
                if v.weekly.len() > 50 {
                    return Err(invalid(&format!("/variants/{i}/weekly"), "at most 50 periods"));
                }
                check_periods(&v.weekly, &format!("/variants/{i}/weekly"))?;
            }
            simple("flag")
        }
        "calendar_schedule" => {
            crate::calendar_rules::check_schedule(core, home, s).map_err(|(at, why)| invalid(&at, &why))?;
            if s.values.is_some() {
                with("number", "value")
            } else {
                simple("flag")
            }
        }
        "group" => check_group(core, home, s, own_id).map(|c| (c, None)),
        "formula" => check_formula(core, home, s, own_id),
        "state_time" | "statistics" => check_stretch(core, home, s, own_id),
        "workday" => {
            workday::check(core, s)?;
            simple("workday")
        }
        alarm::KIND => alarm::check(core, home, s, own_id).map(|c| (c, None)),
        surplus::KIND => surplus::check(core, home, s, own_id).map(|c| (c, None)),
        // No value of its own: energy counts its watts (energy/constant.rs).
        crate::energy::LOAD => match s.watts {
            Some(w) if w.is_finite() && w > 0.0 && w <= crate::energy::MAX_WATTS => Ok((Vec::new(), None)),
            _ => Err(invalid("/watts", "more than 0 and at most 10000 watts")),
        },
        "sum" | "average" | "minimum" | "maximum" | "threshold" | "energy" | "meter" => {
            let inputs = s.inputs();
            let one = matches!(s.kind.as_str(), "threshold" | "energy" | "meter");
            if inputs.is_empty() || inputs.len() > 50 || (one && inputs.len() != 1) {
                return Err(invalid(
                    "/inputs",
                    if one {
                        "exactly one value"
                    } else {
                        "1 to 50 values"
                    },
                ));
            }
            let m = lock(&core.model);
            let mut quantity: Option<String> = None;
            let mut first_def = None;
            for (i, inp) in inputs.iter().enumerate() {
                let at = format!("/inputs/{i}");
                let d = m
                    .devices
                    .get(&inp.device)
                    .filter(|d| d.home == home)
                    .ok_or_else(|| invalid(&at, "no such device"))?;
                if Some(inp.device.as_str()) == own_id {
                    return Err(invalid(&at, "a helper cannot be worked out from itself"));
                }
                let pc = d
                    .part_capability(&inp.part, &inp.capability)
                    .ok_or_else(|| invalid(&at, "the device has no such part and capability"))?;
                if !d.values_of(pc).contains(&inp.value) {
                    return Err(invalid(&at, "the capability has no such value"));
                }
                let def = cat
                    .capability(&inp.capability)
                    .and_then(|c| c.value(&inp.value))
                    .ok_or_else(|| invalid(&at, "unknown value"))?;
                if !def.kind.is_numeric() {
                    return Err(invalid(&at, "a number is needed"));
                }
                let unit = def.unit.clone().unwrap_or_default();
                let q = cat.units.unit(&unit).map(|u| u.quantity.clone()).unwrap_or(unit);
                match &quantity {
                    None => quantity = Some(q),
                    Some(q0) if *q0 != q => {
                        return Err(invalid(&at, "all values must measure the same thing"));
                    }
                    _ => {}
                }
                if first_def.is_none() {
                    first_def = Some((inp.capability.clone(), inp.value.clone(), def.statistics.clone()));
                }
            }
            drop(m);
            let (cap, value, stats) = first_def.ok_or_else(|| invalid("/inputs", "1 to 50 values"))?;
            no_circle(
                core,
                own_id,
                inputs.iter().map(|i| i.device.clone()).collect(),
                "/inputs",
            )?;
            match s.kind.as_str() {
                "threshold" => {
                    if s.above.is_none() && s.below.is_none() {
                        return Err(invalid("/above", "a limit above or below is needed"));
                    }
                    if s.hysteresis.is_some_and(|h| h < 0.0) {
                        return Err(invalid("/hysteresis", "zero or more"));
                    }
                    simple("flag")
                }
                "energy" => {
                    if quantity.as_deref() != Some("power") {
                        return Err(invalid("/inputs/0", "a power value is needed"));
                    }
                    // One helper counts a part's energy: a second is refused.
                    let input = &inputs[0];
                    let m = lock(&core.model);
                    if let Some(other) = m.devices.values().find(|h| {
                        Some(h.id.as_str()) != own_id
                            && crate::energy::roles::counts(h)
                                .is_some_and(|c| c.device == input.device && c.part == input.part)
                    }) {
                        return Err(ApiError::new(
                            axum::http::StatusCode::CONFLICT,
                            "conflict",
                            format!("{} counts this part's energy already", other.name),
                        ));
                    }
                    drop(m);
                    // Power below zero is energy out of the part.
                    Ok((
                        vec![
                            proto::PartCapability::new("energy_meter").with_values(&["imported", "exported"]),
                        ],
                        None,
                    ))
                }
                "meter" => {
                    if stats.as_deref() != Some("total") {
                        return Err(invalid(
                            "/inputs/0",
                            "a value that counts up, such as energy used, is needed",
                        ));
                    }
                    if !matches!(
                        s.period.as_deref(),
                        Some("hour" | "day" | "week" | "month" | "year")
                    ) {
                        return Err(invalid("/period", "hour, day, week, month or year"));
                    }
                    only_value(&cap, &value).map_err(|m| invalid("/inputs/0", m))?;
                    with(&cap, &value)
                }
                _ => {
                    only_value(&cap, &value).map_err(|m| invalid("/inputs/0", m))?;
                    with(&cap, &value)
                }
            }
        }
        _ => Err(invalid(
            "/type",
            "toggle, choice, number, timer, text, date_time, button, counter, schedule, group, sum, average, minimum, maximum, threshold, energy, meter, formula, state_time, statistics, workday, calendar_schedule, alarm, load or surplus",
        )),
    }
}

/// A helper over a stretch of time: one input, its states or its
/// statistic, and the stretch.
fn check_stretch(core: &Arc<Core>, home: &str, s: &Settings, own_id: Option<&str>) -> Checked {
    let inputs = s.inputs();
    if inputs.len() != 1 {
        return Err(invalid("/inputs", "exactly one value"));
    }
    let inp = &inputs[0];
    stretch::Stretch::of(s)?;
    {
        let m = lock(&core.model);
        let d = m
            .devices
            .get(&inp.device)
            .filter(|d| d.home == home)
            .ok_or_else(|| invalid("/inputs/0", "no such device"))?;
        if Some(inp.device.as_str()) == own_id {
            return Err(invalid("/inputs/0", "a helper cannot be worked out from itself"));
        }
        let pc = d
            .part_capability(&inp.part, &inp.capability)
            .ok_or_else(|| invalid("/inputs/0", "the device has no such part and capability"))?;
        if !d.values_of(pc).contains(&inp.value) {
            return Err(invalid("/inputs/0", "the capability has no such value"));
        }
    }
    let def = Catalogue::get()
        .capability(&inp.capability)
        .and_then(|c| c.value(&inp.value))
        .cloned()
        .ok_or_else(|| invalid("/inputs/0", "unknown value"))?;
    if def.live {
        return Err(invalid("/inputs/0", "a live value has no history"));
    }
    no_circle(core, own_id, vec![inp.device.clone()], "/inputs")?;
    if s.kind == "state_time" {
        if !matches!(def.kind, ValueType::Boolean | ValueType::Enum) {
            return Err(invalid("/inputs/0", "true or false, or one of a list, is needed"));
        }
        let (kind, options) =
            stretch::input_type(core, &inp.key()).ok_or_else(|| invalid("/inputs/0", "unknown value"))?;
        stretch::check_states(s.states.as_deref().unwrap_or(&[]), kind, &options)?;
        return Ok((vec![proto::PartCapability::new("state_time")], None));
    }
    stretch::statistic(s)?;
    if !def.kind.is_numeric() {
        return Err(invalid("/inputs/0", "a number is needed"));
    }
    only_value(&inp.capability, &inp.value).map_err(|m| invalid("/inputs/0", m))?;
    Ok((
        vec![proto::PartCapability::new(&inp.capability).with_values(&[inp.value.as_str()])],
        None,
    ))
}

/// A helper that is worked out from (or commands) other helpers may not,
/// through them, depend on itself.
fn no_circle(core: &Core, own_id: Option<&str>, start: Vec<String>, field: &str) -> Result<(), ApiError> {
    let Some(own) = own_id else { return Ok(()) };
    let h = lock(&core.helpers);
    let mut stack = start;
    let mut seen = HashSet::new();
    while let Some(d) = stack.pop() {
        if d == own {
            return Err(invalid(
                field,
                "the helpers would be worked out from each other in a circle",
            ));
        }
        if !seen.insert(d.clone()) {
            continue;
        }
        if let Some(s2) = h.settings.get(&d) {
            stack.extend(h.sources(&d, s2));
        }
    }
    Ok(())
}

/// A group: its members, all of one kind, and what they all can do.
fn check_group(
    core: &Core,
    home: &str,
    s: &Settings,
    own_id: Option<&str>,
) -> Result<Vec<proto::PartCapability>, ApiError> {
    let of = s.of.as_deref().unwrap_or_default();
    let (kinds, offered) = group_caps(of).ok_or_else(|| invalid("/of", "light, switch, cover or fan"))?;
    let members = s.members();
    if !(2..=MAX_MEMBERS).contains(&members.len()) {
        return Err(invalid("/members", "2 to 50 device parts"));
    }
    let groups: HashSet<String> = lock(&core.helpers)
        .settings
        .iter()
        .filter(|(_, x)| x.kind == "group")
        .map(|(k, _)| k.clone())
        .collect();
    let m = lock(&core.model);
    let mut seen = HashSet::new();
    let mut parts: Vec<&proto::Part> = Vec::new();
    for (i, mb) in members.iter().enumerate() {
        let at = format!("/members/{i}");
        if !seen.insert(mb) {
            return Err(invalid(&at, "this part is in the group twice"));
        }
        if Some(mb.device.as_str()) == own_id || groups.contains(&mb.device) {
            return Err(invalid(&at, "a group cannot hold a group"));
        }
        let d = m
            .devices
            .get(&mb.device)
            .filter(|d| d.home == home)
            .ok_or_else(|| invalid(&at, "no such device"))?;
        let p = d
            .part(&mb.part)
            .ok_or_else(|| invalid(&at, "the device has no such part"))?;
        if !kinds.contains(&d.part_kind(&mb.part).as_str()) {
            return Err(invalid(
                &at,
                format!("this part is not of the group's kind ({of})"),
            ));
        }
        parts.push(p);
    }
    let mut out = Vec::new();
    for cap in offered.iter().copied() {
        let pcs: Vec<&proto::PartCapability> = parts
            .iter()
            .filter_map(|p| p.capabilities.iter().find(|c| c.capability == cap))
            .collect();
        if pcs.len() != parts.len() {
            continue;
        }
        let mut pc = proto::PartCapability::new(cap);
        let all = |list: &dyn Fn(&proto::PartCapability) -> &Vec<String>| -> Vec<String> {
            list(pcs[0])
                .iter()
                .filter(|x| pcs.iter().all(|c| list(c).contains(x)))
                .cloned()
                .collect()
        };
        pc.values = all(&|c| &c.values);
        pc.features = all(&|c| &c.features);
        for (key, l0) in &pcs[0].limits {
            let ls: Vec<&proto::Limits> = pcs.iter().filter_map(|c| c.limits.get(key)).collect();
            if ls.len() != pcs.len() {
                continue;
            }
            let both = |f: fn(&proto::Limits) -> Option<f64>, pick: fn(f64, f64) -> f64| {
                ls.iter()
                    .map(|l| f(l))
                    .collect::<Option<Vec<f64>>>()
                    .and_then(|v| v.into_iter().reduce(pick))
            };
            let options = l0.options.as_ref().map(|o| {
                o.iter()
                    .filter(|x| {
                        ls.iter()
                            .all(|l| l.options.as_ref().is_some_and(|lo| lo.contains(x)))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            });
            pc.limits.insert(
                key.clone(),
                proto::Limits::new()
                    .min(both(|l| l.min, f64::max))
                    .max(both(|l| l.max, f64::min))
                    .step(l0.step)
                    .options(options),
            );
        }
        out.push(pc);
    }
    if out.is_empty() {
        return Err(invalid(
            "/members",
            "the parts have nothing in common to show or command",
        ));
    }
    Ok(out)
}

/// A formula: checked as a rule's expression is. It gives true or false
/// (`flag`), a plain number (`figure`), or a number of a quantity, shown as
/// the first value it reads of that quantity.
fn check_formula(core: &Arc<Core>, home: &str, s: &Settings, own_id: Option<&str>) -> Checked {
    let json = s
        .formula
        .as_ref()
        .ok_or_else(|| invalid("/formula", "a formula is needed"))?;
    let f =
        crate::automation::with_home(core, home, |h| homesm_rules::check_formula(json, h)).map_err(|p| {
            let first = p.into_iter().next();
            invalid(
                &format!("/formula{}", first.as_ref().map(|x| x.at.as_str()).unwrap_or("")),
                first
                    .map(|x| x.message)
                    .unwrap_or_else(|| "the formula cannot be read".into()),
            )
        })?;
    let values = f.values();
    if let Some(own) = own_id
        && values.iter().any(|k| k.0 == own)
    {
        return Err(invalid("/formula", "a helper cannot be worked out from itself"));
    }
    no_circle(
        core,
        own_id,
        values.iter().map(|k| k.0.clone()).collect(),
        "/formula",
    )?;
    let cap = match f.gives {
        Gives::Bool => proto::PartCapability::new("flag"),
        Gives::Number(None) => proto::PartCapability::new("figure"),
        Gives::Number(Some(q)) => {
            let cat = Catalogue::get();
            let fits: Vec<&ValueNames> = values
                .iter()
                .filter(|k| {
                    cat.capability(&k.2)
                        .and_then(|c| c.value(&k.3))
                        .and_then(|v| v.unit.as_deref())
                        .and_then(|u| cat.units.unit(u))
                        .is_some_and(|u| u.quantity == q)
                        && only_value(&k.2, &k.3).is_ok()
                })
                .collect();
            // A capability without commands first: a worked-out value is read, not set.
            let k = fits
                .iter()
                .find(|k| cat.capability(&k.2).is_some_and(|c| c.commands.is_empty()))
                .or(fits.first())
                .ok_or_else(|| {
                    invalid(
                        "/formula",
                        "the result needs, among the values it reads, one of its kind that stands alone",
                    )
                })?;
            proto::PartCapability::new(&k.2).with_values(&[k.3.as_str()])
        }
    };
    Ok((vec![cap], Some(f)))
}

/// A worked-out value takes its input's capability; that capability may
/// have no other required value.
fn only_value(cap: &str, value: &str) -> Result<(), &'static str> {
    let c = Catalogue::get().capability(cap).ok_or("unknown capability")?;
    if c.values.iter().any(|v| v.id != value && !v.optional) {
        return Err("this value cannot be worked out on its own");
    }
    Ok(())
}

fn device_info(mid: &str, name: &str, s: &Settings, caps: Vec<proto::PartCapability>) -> proto::Device {
    // A surplus manager has a part per load besides `main`.
    let parts = if s.kind == surplus::KIND {
        surplus::parts(s, caps, name)
    } else {
        vec![proto::Part::new("main", caps).label(name.to_owned())]
    };
    proto::Device::new(
        mid.to_owned(),
        vec![proto::Identifier::new("vendor", format!("helper:{mid}"))],
        proto::Availability::Online,
        parts,
    )
    .maker("homesm")
    .model(model_name(&s.kind))
    .kind("helper")
}

fn model_name(kind: &str) -> &'static str {
    match kind {
        "toggle" => "Switch",
        "choice" => "Choice",
        "number" => "Number",
        "timer" => "Timer",
        "text" => "Text",
        "date_time" => "Date and time",
        "button" => "Button",
        "counter" => "Counter",
        "schedule" => "Weekly schedule",
        "group" => "Group",
        "sum" => "Sum",
        "average" => "Average",
        "minimum" => "Minimum",
        "maximum" => "Maximum",
        "threshold" => "Threshold",
        "energy" => "Energy from power",
        "meter" => "Meter",
        "formula" => "Formula",
        "state_time" => "Time in a state",
        "statistics" => "Statistics",
        "workday" => "Workday",
        "calendar_schedule" => "Schedule from a calendar",
        alarm::KIND => "Wake-up alarm",
        surplus::KIND => "Surplus manager",
        crate::energy::LOAD => "Constant load",
        _ => "Helper",
    }
}

// ------------------------------------------------------------------ adding and changing

/// Adds a helper to a home and answers with its device id.
pub async fn add(
    core: &Arc<Core>,
    home: &str,
    name: &str,
    place: Option<String>,
    mut settings: Settings,
) -> Result<String, ApiError> {
    if settings.kind == alarm::KIND {
        alarm::normalise(&mut settings);
    }
    if settings.kind == surplus::KIND {
        surplus::normalise(&mut settings);
    }
    let count = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .count();
    if count >= MAX_HELPERS {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "at most 200 helpers",
        ));
    }
    let (caps, formula) = check(core, home, &settings, None)?;
    let mid = format!("h{}", homesm_base::ids::random(8));
    let info = device_info(&mid, name, &settings, caps);
    lock(&core.adding).hint(MODULE, &mid, home);
    core.module_devices(MODULE, vec![info], false);
    let id = lock(&core.model)
        .device_id_for(MODULE, &mid)
        .cloned()
        .ok_or_else(|| ApiError::internal("the helper was not added"))?;
    save(core, &id, &settings, None).await?;
    if let Some(pl) = place {
        {
            let mut m = lock(&core.model);
            if let Some(d) = m.devices.get_mut(&id) {
                d.place = Some(pl.clone());
            }
        }
        let id2 = id.clone();
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute("UPDATE device SET place = ?1 WHERE id = ?2", params![pl, id2])
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await?;
    }
    {
        let mut h = lock(&core.helpers);
        h.settings.insert(id.clone(), settings.clone());
        if let Some(f) = formula {
            h.formulas.insert(id.clone(), f);
        }
        h.rebuild_deps();
    }
    set_device_settings(core, &id, &settings);
    constant_changed(core, None, &id).await;
    start_values(core, &id, &settings);
    refresh(core, &id);
    core.helpers_wake.notify_one();
    core.device_changed(&id);
    if settings.kind == "workday" {
        crate::automation::calendar::own_days_changed(core);
    }
    let id2 = id.clone();
    core.db
        .call(move |dbs| crate::changes::record(&dbs.home, None, "helper.added", &id2, None))
        .await?;
    Ok(id)
}

/// Changes a helper's settings; its type stays.
pub async fn change(core: &Arc<Core>, id: &str, mut settings: Settings) -> Result<(), ApiError> {
    let old = lock(&core.helpers)
        .settings
        .get(id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("helper"))?;
    if settings.kind.is_empty() {
        settings.kind = old.kind.clone();
    }
    if settings.kind != old.kind {
        return Err(invalid("/type", "a helper's type cannot change; add a new one"));
    }
    if settings.kind == alarm::KIND {
        if settings.person != old.person {
            return Err(invalid(
                "/person",
                "an alarm's person cannot change; add a new one",
            ));
        }
        alarm::normalise(&mut settings);
    }
    if settings.kind == surplus::KIND {
        surplus::normalise(&mut settings);
    }
    let home = core.home_of_device(id);
    let (caps, formula) = check(core, &home, &settings, Some(id))?;
    let before = lock(&core.model).devices.get(id).cloned();
    let (mid, name) = {
        let m = lock(&core.model);
        let d = m.devices.get(id).ok_or_else(|| ApiError::not_found("helper"))?;
        (
            d.module_device.clone(),
            d.info
                .parts
                .first()
                .and_then(|p| p.label.clone())
                .unwrap_or_else(|| d.name.clone()),
        )
    };
    core.module_devices(MODULE, vec![device_info(&mid, &name, &settings, caps)], false);
    save_changed(core, id, &settings).await?;
    {
        let mut h = lock(&core.helpers);
        h.settings.insert(id.to_owned(), settings.clone());
        h.formulas.remove(id);
        if let Some(f) = formula {
            h.formulas.insert(id.to_owned(), f);
        }
        h.meters.remove(id);
        h.carried.remove(id);
        h.trackers.remove(id);
        h.due.remove(id);
        // A surplus manager keeps what it knows of the loads that stay.
        if let Some(old) = h.surplus.remove(id) {
            h.surplus
                .insert(id.to_owned(), surplus::kept_for(&old, &settings));
        }
        h.rebuild_deps();
    }
    set_device_settings(core, id, &settings);
    constant_changed(core, before.as_ref(), id).await;
    start_values(core, id, &settings);
    refresh(core, id);
    core.helpers_wake.notify_one();
    core.device_changed(id);
    if settings.kind == "workday" {
        crate::automation::calendar::own_days_changed(core);
    }
    Ok(())
}

/// A load helper added (`before` none) or given other watts: its home's
/// energy days from the day it was added are made again, as it counts its
/// watts every hour since (energy/constant.rs). The model holds the change.
async fn constant_changed(core: &Core, before: Option<&DeviceRec>, id: &str) {
    let redo = {
        let m = lock(&core.model);
        m.devices
            .get(id)
            .map(|d| crate::energy::constant::redo_days(&m, before, Some(d)))
            .unwrap_or_default()
    };
    for (home, day) in redo {
        crate::energy::days::redo(core, &home, day).await;
    }
}

/// A helper was removed with its device; a ringing alarm's notification
/// is marked done.
pub fn forget(core: &Core, id: &str) {
    let run = {
        let mut h = lock(&core.helpers);
        if h.settings.remove(id).is_none() {
            return;
        }
        h.formulas.remove(id);
        h.meters.remove(id);
        h.carried.remove(id);
        h.trackers.remove(id);
        h.due.remove(id);
        surplus::forget(&mut h, id);
        h.rebuild_deps();
        h.alarms.remove(id)
    };
    let id2 = id.to_owned();
    core.db.post(move |dbs| {
        let _ = dbs
            .home
            .execute("DELETE FROM helper WHERE device = ?1", params![id2]);
    });
    if let Some(run) = run {
        alarm::forgotten(core, run);
    }
}

fn stored_text(s: &Settings) -> String {
    serde_json::to_string(&Stored {
        format: FORMAT,
        settings: s.clone(),
    })
    .unwrap_or_default()
}

/// The home whose days an energy-from-power helper's settings change, as
/// it counts a part's energy (energy/days.rs): none for any other helper.
fn energy_home(core: &Core, id: &str, s: &Settings) -> Option<String> {
    let energy = serde_json::to_value(s).ok()?.get("type").and_then(Json::as_str) == Some("energy");
    energy
        .then(|| lock(&core.model).devices.get(id).map(|d| d.home.clone()))
        .flatten()
}

async fn save(core: &Core, id: &str, s: &Settings, state: Option<Json>) -> Result<(), ApiError> {
    let (id2, text, st) = (id.to_owned(), stored_text(s), state.map(|x| x.to_string()));
    let home = energy_home(core, id, s);
    core.db
        .call(move |dbs| {
            if let Some(h) = &home {
                crate::energy::days::redo_from(dbs, h, i64::MIN)?;
            }
            dbs.home
                .execute(
                    "INSERT INTO helper (device, settings, state) VALUES (?1, ?2, ?3)
                     ON CONFLICT(device) DO UPDATE SET settings = ?2, state = COALESCE(?3, state)",
                    params![id2, text, st],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(ApiError::internal)
}

/// Writes changed settings and records the change, with the settings before.
async fn save_changed(core: &Core, id: &str, s: &Settings) -> Result<(), ApiError> {
    let (id2, text) = (id.to_owned(), stored_text(s));
    let home = energy_home(core, id, s);
    core.db
        .call(move |dbs| {
            if let Some(h) = &home {
                crate::energy::days::redo_from(dbs, h, i64::MIN)?;
            }
            let before = crate::changes::snap(&dbs.home, "helper", &id2);
            dbs.home
                .execute(
                    "UPDATE helper SET settings = ?1 WHERE device = ?2",
                    params![text, id2],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, None, "helper.changed", &id2, before)
        })
        .await
        .map_err(ApiError::internal)
}

fn set_device_settings(core: &Core, id: &str, s: &Settings) {
    if let Some(d) = lock(&core.model).devices.get_mut(id) {
        d.helper = serde_json::to_value(s).ok();
    }
}

/// Reads the helpers' settings at start, gives every helper a value and
/// starts the task that keeps timers, schedules and meters. Settings of a
/// newer format than this core knows are left as they are, unused.
pub fn start(core: &Arc<Core>, rows: Vec<(String, String, Option<String>)>) {
    let mut newer = HashSet::new();
    {
        let mut h = lock(&core.helpers);
        for (id, settings, state) in rows {
            let Ok(st) = serde_json::from_str::<Stored>(&settings) else {
                continue;
            };
            if st.format > FORMAT {
                tracing::warn!(
                    "helper {id}: its settings are of format {}, newer than this core's",
                    st.format
                );
                newer.insert(id);
                continue;
            }
            if st.settings.kind == alarm::KIND {
                // An alarm as it was: ringing, snoozed, skipping its next ring.
                if let Some(run) = state
                    .as_deref()
                    .and_then(|x| serde_json::from_str::<alarm::Run>(x).ok())
                {
                    h.alarms.insert(id.clone(), run);
                }
            } else if st.settings.kind == surplus::KIND {
                // A surplus manager as it was: each load's minutes today,
                // since when it is on or off, its hold.
                if let Some(x) = state
                    .as_deref()
                    .and_then(|x| serde_json::from_str::<surplus::State>(x).ok())
                {
                    h.surplus.insert(id.clone(), x);
                }
            } else if let Some(st) = state.and_then(|x| serde_json::from_str::<Json>(&x).ok())
                && let (Some(p), Some(b)) = (st["period_start"].as_i64(), st["base"].as_f64())
            {
                h.meters.insert(id.clone(), (p, b));
            }
            h.settings.insert(id, st.settings);
        }
        // Helpers added before their settings were kept: a switch or a
        // choice, read from the device itself, and kept from now on.
        let older: Vec<(String, Settings)> = {
            let m = lock(&core.model);
            m.devices
                .values()
                .filter(|d| d.module == MODULE && !h.settings.contains_key(&d.id) && !newer.contains(&d.id))
                .filter_map(|d| {
                    let c = d.info.parts.first()?.capabilities.first()?;
                    let s = match c.capability.as_str() {
                        "onoff" => Settings {
                            kind: "toggle".into(),
                            ..Settings::default()
                        },
                        "choice" => Settings {
                            kind: "choice".into(),
                            options: c.limits.get("option").and_then(|l| l.options.clone()),
                            ..Settings::default()
                        },
                        _ => return None,
                    };
                    Some((d.id.clone(), s))
                })
                .collect()
        };
        for (id, s) in older {
            let (id2, text) = (id.clone(), stored_text(&s));
            core.db.post(move |dbs| {
                let _ = dbs.home.execute(
                    "INSERT OR IGNORE INTO helper (device, settings) VALUES (?1, ?2)",
                    params![id2, text],
                );
            });
            h.settings.insert(id, s);
        }
    }
    // Formulas are checked against the home as it is at start.
    let formulas: Vec<(String, Json)> = lock(&core.helpers)
        .settings
        .iter()
        .filter_map(|(k, s)| Some((k.clone(), s.formula.clone()?)))
        .collect();
    for (id, json) in formulas {
        let home = core.home_of_device(&id);
        match crate::automation::with_home(core, &home, |h| homesm_rules::check_formula(&json, h)) {
            Ok(f) => {
                lock(&core.helpers).formulas.insert(id, f);
            }
            Err(p) => tracing::warn!(
                "helper {id}: its formula does not check: {}",
                p.first().map(|x| x.message.as_str()).unwrap_or("")
            ),
        }
    }
    lock(&core.helpers).rebuild_deps();
    let ids: Vec<(String, Settings)> = lock(&core.helpers)
        .settings
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (id, s) in &ids {
        set_device_settings(core, id, s);
        start_values(core, id, s);
    }
    for (id, _) in &ids {
        refresh(core, id);
    }
    let core2 = core.clone();
    tokio::spawn(async move { run(core2).await });
}

/// A helper's first values, where it has none (new, or lost with an
/// unwritten minute).
fn start_values(core: &Arc<Core>, id: &str, s: &Settings) {
    let mut readings = Vec::new();
    {
        let m = lock(&core.model);
        let has = |cap: &str, v: &str| {
            m.values
                .contains_key(&(id.to_owned(), "main".to_owned(), cap.to_owned(), v.to_owned()))
        };
        match s.kind.as_str() {
            "toggle" if !has("onoff", "on") => readings.push(("onoff", "on", Data::Bool(false))),
            "choice" if !has("choice", "option") => {
                if let Some(o) = s.options.as_ref().and_then(|o| o.first()) {
                    readings.push(("choice", "option", Data::Text(o.clone())));
                }
            }
            "number" if !has("number", "value") => {
                let v = s.initial.or(s.min).unwrap_or(0.0);
                readings.push(("number", "value", Data::Number(v)));
            }
            "counter" if !has("counter", "count") => {
                readings.push(("counter", "count", Data::Number(counter_start(s))));
            }
            "text" if !has("text", "text") => readings.push(("text", "text", Data::Text(String::new()))),
            "timer" if !has("timer", "state") => readings.push(("timer", "state", Data::Text("idle".into()))),
            "energy" => {
                for way in [IMPORTED, EXPORTED] {
                    if !has("energy_meter", way) {
                        readings.push(("energy_meter", way, Data::Number(0.0)));
                    }
                }
            }
            _ => {}
        }
    }
    emit(core, id, readings, None);
}

/// An energy-from-power helper's two totals, into the part and out of it.
const IMPORTED: &str = "imported";
const EXPORTED: &str = "exported";

/// The energy of a power that went from `w0` to `w1` in a straight line over
/// `hours`, each way: what lies above zero (into the part) and below it
/// (out of it), a step across zero split where it crosses.
fn each_way(w0: f64, w1: f64, hours: f64) -> [f64; 2] {
    if w0 >= 0.0 && w1 >= 0.0 {
        return [(w0 + w1) / 2.0 * hours, 0.0];
    }
    if w0 <= 0.0 && w1 <= 0.0 {
        return [0.0, -(w0 + w1) / 2.0 * hours];
    }
    // Across zero: the share of the time before it crosses.
    let f = w0 / (w0 - w1);
    let (a, b) = (w0 * f * hours / 2.0, w1 * (1.0 - f) * hours / 2.0);
    [a.max(0.0) + b.max(0.0), -(a.min(0.0) + b.min(0.0))]
}

/// Where a counter starts, and starts again.
fn counter_start(s: &Settings) -> f64 {
    s.initial.or(s.min).unwrap_or(0.0)
}

// ------------------------------------------------------------------ values

fn emit(core: &Arc<Core>, id: &str, list: Vec<(&str, &str, Data)>, cause: Option<Cause>) {
    emit_at(core, id, list, cause, now_ms());
}

/// [`emit`], the values read at `now`.
fn emit_at(core: &Arc<Core>, id: &str, list: Vec<(&str, &str, Data)>, cause: Option<Cause>, now: i64) {
    if list.is_empty() {
        return;
    }
    let Some(mid) = lock(&core.model).devices.get(id).map(|d| d.module_device.clone()) else {
        return;
    };
    let readings = list
        .into_iter()
        .map(|(c, v, data)| {
            let quality = if data.is_null() {
                Quality::Unknown
            } else {
                Quality::Fresh
            };
            proto::Reading::new(mid.clone(), "main", c, v, data)
                .quality(quality)
                .at(now)
                .cause(cause.clone())
        })
        .collect();
    core.module_readings(MODULE, readings);
}

fn current(core: &Core, key: &ValueNames) -> Option<(Data, Quality, i64)> {
    lock(&core.model)
        .values
        .get(key)
        .map(|v| (v.data.clone(), v.quality, v.at))
}

fn number_of(core: &Core, key: &ValueNames) -> Option<f64> {
    current(core, key)
        .filter(|(_, q, _)| matches!(q, Quality::Fresh | Quality::Stale))
        .and_then(|(d, _, _)| d.as_f64())
}

/// Values changed: the helpers worked out from them follow. `keys` are
/// every reading that arrived, changed or not (energy needs every one).
pub fn on_values(core: &Arc<Core>, keys: &[ValueKey]) {
    // A surplus manager follows its home's grid and battery parts and its
    // loads (energy/surplus.rs).
    for id in surplus::watching(core, keys) {
        surplus::refresh(core, &id);
    }
    let todo: Vec<String> = {
        let h = lock(&core.helpers);
        if h.deps.is_empty() && h.part_deps.is_empty() && h.count_deps.is_empty() {
            return;
        }
        let mut ids: Vec<String> = Vec::new();
        for k in keys {
            ids.extend(h.deps.get(&**k).into_iter().flatten().cloned());
            if !h.part_deps.is_empty() {
                ids.extend(
                    h.part_deps
                        .get(&(k.0.clone(), k.1.clone()))
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
            if !h.count_deps.is_empty() {
                ids.extend(
                    h.count_deps
                        .get(&(k.2.clone(), k.3.clone()))
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
        }
        ids.sort();
        ids.dedup();
        ids
    };
    if todo.is_empty() {
        return;
    }
    let depth = lock(&core.helpers).depth.fetch_add(1, Ordering::Relaxed);
    if depth < MAX_DEPTH {
        for id in todo {
            refresh(core, &id);
        }
    }
    lock(&core.helpers).depth.fetch_sub(1, Ordering::Relaxed);
}

/// The home's or a person's holidays changed: every workday helper works
/// its values out again.
pub fn workday_changed(core: &Arc<Core>) {
    let ids: Vec<String> = lock(&core.helpers)
        .settings
        .iter()
        .filter(|(_, s)| s.kind == "workday")
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        refresh(core, &id);
    }
    // The day types of the homes follow the areas and the own days.
    crate::automation::calendar::own_days_changed(core);
    let homes: Vec<String> = lock(&core.auto).homes_with_engines();
    crate::automation::calendar::day_types_changed(core, &homes);
}

/// A home's calendars changed: its schedules from a calendar are worked
/// out again, at once, so that one holds after a sync or a long outage.
pub fn calendar_schedules_changed(core: &Arc<Core>, home: &str) {
    let ids: Vec<String> = {
        let h = lock(&core.helpers);
        let m = lock(&core.model);
        h.settings
            .iter()
            .filter(|(id, s)| s.kind == "calendar_schedule" && m.device_home(id) == Some(home))
            .map(|(id, _)| id.clone())
            .collect()
    };
    for id in ids {
        refresh(core, &id);
    }
    core.helpers_wake.notify_one();
}

/// Works out a helper's value again.
fn refresh(core: &Arc<Core>, id: &str) {
    let Some(s) = lock(&core.helpers).settings.get(id).cloned() else {
        return;
    };
    let key = |c: &str, v: &str| (id.to_owned(), "main".to_owned(), c.to_owned(), v.to_owned());
    match s.kind.as_str() {
        "schedule" => {
            let on = schedule_on(core, id, &s, now_ms());
            if current(core, &key("flag", "on")).map(|x| x.0) != Some(Data::Bool(on)) {
                emit(core, id, vec![("flag", "on", Data::Bool(on))], None);
            }
        }
        "group" => refresh_group(core, id, &s),
        "calendar_schedule" => {
            let (value, next) = crate::calendar_rules::schedule_now(core, id, &s, now_ms());
            let (c, v) = if s.values.is_some() {
                ("number", "value")
            } else {
                ("flag", "on")
            };
            if current(core, &key(c, v)).map(|x| x.0) != Some(value.clone()) {
                emit(core, id, vec![(c, v, value)], None);
            }
            let mut h = lock(&core.helpers);
            match next {
                Some(at) => {
                    h.due.insert(id.to_owned(), at);
                }
                None => {
                    h.due.remove(id);
                }
            }
        }
        "state_time" | "statistics" => refresh_stretch(core, id, &s),
        alarm::KIND => alarm::refresh(core, id),
        surplus::KIND => surplus::refresh(core, id),
        "workday" => {
            let tz = core.device_time_zone(id);
            let now = now_ms();
            let (home, lang) = {
                let m = lock(&core.model);
                (
                    m.device_home(id).unwrap_or(crate::model::FIRST_HOME).to_owned(),
                    m.home_language(),
                )
            };
            let list: Vec<(&str, &str, Data)> =
                workday::values(core, &home, &s, &tz, tz.local_day(now), &lang)
                    .into_iter()
                    .filter(|(v, d)| current(core, &key("workday", v)).map(|x| x.0) != Some(d.clone()))
                    .map(|(v, d)| ("workday", v, d))
                    .collect();
            emit(core, id, list, None);
            lock(&core.helpers)
                .due
                .insert(id.to_owned(), period_next(&tz, "day", now));
        }
        "formula" => {
            let Some(f) = lock(&core.helpers).formulas.get(id).cloned() else {
                return;
            };
            let Some(pc) = lock(&core.model)
                .devices
                .get(id)
                .and_then(|d| d.info.parts.first()?.capabilities.first().cloned())
            else {
                return;
            };
            let cat = Catalogue::get();
            let cap = cat.capability(&pc.capability);
            let value = match pc.values.first() {
                Some(v) => v.clone(),
                None => cap
                    .and_then(|c| c.values.first())
                    .map(|v| v.id.clone())
                    .unwrap_or_default(),
            };
            let unit = cap
                .and_then(|c| c.value(&value))
                .and_then(|v| v.unit.as_deref())
                .filter(|u| *u != "count");
            let home = core.home_of_device(id);
            let data = crate::automation::with_home(core, &home, |h| f.eval(h, unit));
            if current(core, &key(&pc.capability, &value)).map(|x| x.0) != Some(data.clone()) {
                emit(core, id, vec![(&pc.capability, &value, data)], None);
            }
        }
        "sum" | "average" | "minimum" | "maximum" => {
            let nums: Vec<f64> = s
                .inputs()
                .iter()
                .filter_map(|i| number_of(core, &i.key()))
                .collect();
            let v = if nums.is_empty() {
                None
            } else {
                Some(match s.kind.as_str() {
                    "sum" => nums.iter().sum(),
                    "average" => nums.iter().sum::<f64>() / nums.len() as f64,
                    "minimum" => nums.iter().cloned().fold(f64::MAX, f64::min),
                    _ => nums.iter().cloned().fold(f64::MIN, f64::max),
                })
            };
            let Some(first) = s.inputs().first() else { return };
            let data = v
                .map(|x| Data::Number((x * 1000.0).round() / 1000.0))
                .unwrap_or(Data::Null);
            let k = key(&first.capability, &first.value);
            if current(core, &k).map(|x| x.0) != Some(data.clone()) {
                emit(core, id, vec![(&first.capability, &first.value, data)], None);
            }
        }
        "threshold" => {
            let Some(inp) = s.inputs().first() else { return };
            let Some(x) = number_of(core, &inp.key()) else {
                return;
            };
            let was = current(core, &key("flag", "on"))
                .and_then(|d| d.0.as_bool())
                .unwrap_or(false);
            let hy = s.hysteresis.unwrap_or(0.0);
            let on = match (s.above, s.below) {
                (Some(a), None) => {
                    if was {
                        x > a - hy
                    } else {
                        x > a
                    }
                }
                (None, Some(b)) => {
                    if was {
                        x < b + hy
                    } else {
                        x < b
                    }
                }
                (Some(a), Some(b)) => {
                    if was {
                        x > a - hy || x < b + hy
                    } else {
                        x > a || x < b
                    }
                }
                (None, None) => false,
            };
            if current(core, &key("flag", "on")).map(|x| x.0) != Some(Data::Bool(on)) {
                emit(core, id, vec![("flag", "on", Data::Bool(on))], None);
            }
        }
        "energy" => {
            let Some(inp) = s.inputs().first() else { return };
            let Some((Data::Number(w), q, at)) = current(core, &inp.key()) else {
                return;
            };
            if !matches!(q, Quality::Fresh | Quality::Stale) {
                return;
            }
            // Each way: into the part (power above zero) and out of it.
            let known = [IMPORTED, EXPORTED].map(|way| number_of(core, &key("energy_meter", way)));
            // When the totals were last read: at the time of the power they
            // were counted from.
            let read_at = current(core, &key("energy_meter", IMPORTED)).map(|x| x.2);
            let last = lock(&core.helpers).meters.get(id).cloned();
            // `meters` holds the power and its time at the last reading.
            let mut added = [0.0, 0.0];
            let mut silent = false;
            if let Some((t0, w0)) = last
                && at > t0
            {
                if at - t0 > HOUR {
                    // Silent for more than an hour: nothing is counted for
                    // that time, and the hour it ends in says so.
                    silent = true;
                } else {
                    added = each_way(w0, w, (at - t0) as f64 / HOUR as f64);
                }
            }
            lock(&core.helpers).meters.insert(id.to_owned(), (at, w));
            // The totals as they are: both read together.
            let as_they_are = |known: [Option<f64>; 2]| {
                [IMPORTED, EXPORTED]
                    .into_iter()
                    .zip(known)
                    .filter_map(|(way, k)| k.map(|t| ("energy_meter", way, Data::Number(t))))
                    .collect::<Vec<_>>()
            };
            if silent && known[0].is_some() {
                let vids: Vec<i64> = {
                    let m = lock(&core.model);
                    [IMPORTED, EXPORTED]
                        .iter()
                        .filter_map(|way| m.value_ids.get(&key("energy_meter", way)).copied())
                        .collect()
                };
                for vid in vids {
                    lock(&core.history).silence(vid);
                }
                // The totals as they were, so that their history has the hour.
                emit_at(core, id, as_they_are(known), None, at);
            } else if added.iter().any(|a| *a > 0.0) {
                // A total is shown to 0.1 Wh; what a step counts beyond it
                // is carried to the next, so a low power read often is not
                // rounded away (while the total is the one shown).
                let shown = {
                    let mut h = lock(&core.helpers);
                    let c = h.carried.entry(id.to_owned()).or_insert([(f64::NAN, 0.0); 2]);
                    [0, 1].map(|i| {
                        let carry = Some(c[i])
                            .filter(|(shown, _)| known[i].is_some_and(|k| (k - shown).abs() < 1e-9))
                            .map_or(0.0, |(_, carry)| carry);
                        let exact = known[i].unwrap_or(0.0) + carry + added[i];
                        let v = (exact * 10.0).round() / 10.0;
                        c[i] = (v, exact - v);
                        Some(v)
                    })
                };
                emit_at(core, id, as_they_are(shown), None, at);
            } else if let (Some(_), Some(read_at)) = (known[0], read_at)
                && at - read_at >= crate::history::REPEAT_MS
            {
                // Nothing used: the totals are read again as they were, at
                // least every 5 minutes while the power is read, so that the
                // hours they stand still are not a gap their next energy is
                // spread over (architecture.md, "Totals").
                emit_at(core, id, as_they_are(known), None, at);
            }
        }
        "meter" => {
            let Some(inp) = s.inputs().first() else { return };
            let Some(x) = number_of(core, &inp.key()) else {
                return;
            };
            let tz = core.device_time_zone(id);
            let start = period_start(&tz, s.period.as_deref().unwrap_or("day"), now_ms());
            let known = lock(&core.helpers).meters.get(id).cloned();
            let first = known.is_none();
            let (p, mut base) = known.unwrap_or((start, x));
            let mut changed_period = p != start;
            if changed_period {
                // A new period: it counts from the reading at its start.
                base = x;
            }
            if x < base {
                // The input counted again from zero.
                base = 0.0;
                changed_period = true;
            }
            lock(&core.helpers).meters.insert(id.to_owned(), (start, base));
            if changed_period || first {
                let (id2, st) = (
                    id.to_owned(),
                    json!({ "period_start": start, "base": base }).to_string(),
                );
                core.db.post(move |dbs| {
                    let _ = dbs
                        .home
                        .execute("UPDATE helper SET state = ?1 WHERE device = ?2", params![st, id2]);
                });
            }
            let v = ((x - base) * 1000.0).round() / 1000.0;
            let k = key(&inp.capability, &inp.value);
            if current(core, &k).map(|c| c.0) != Some(Data::Number(v)) {
                emit(
                    core,
                    id,
                    vec![(&inp.capability, &inp.value, Data::Number(v))],
                    None,
                );
            }
        }
        _ => {}
    }
}

/// Has every helper over a stretch of time read its stretch from history
/// anew: what history holds was written past them (a demo's past).
pub(crate) fn read_stretches_again(core: &Arc<Core>) {
    {
        let mut h = lock(&core.helpers);
        let now = now_ms();
        let ids: Vec<String> = h.trackers.drain().map(|(id, _)| id).collect();
        h.due.extend(ids.into_iter().map(|id| (id, now)));
    }
    core.helpers_wake.notify_one();
}

/// A helper over a stretch of time: its tracker is read from history the
/// first time, then kept.
fn refresh_stretch(core: &Arc<Core>, id: &str, s: &Settings) {
    let now = now_ms();
    let kept = lock(&core.helpers).trackers.remove(id);
    let Some(mut tracker) = kept.or_else(|| stretch::load(core, id, s)) else {
        return;
    };
    let (list, next) = stretch::work_out(core, id, s, &mut tracker, now);
    {
        let mut h = lock(&core.helpers);
        // Removed or changed meanwhile: its new settings start again.
        if h.settings.get(id) == Some(s) {
            h.trackers.insert(id.to_owned(), tracker);
            match next {
                Some(n) => h.due.insert(id.to_owned(), n),
                None => h.due.remove(id),
            };
        }
    }
    let changed: Vec<(String, String, Data)> = list
        .into_iter()
        .filter(|(c, v, d)| {
            current(core, &(id.to_owned(), "main".to_owned(), c.clone(), v.clone())).map(|x| x.0)
                != Some(d.clone())
        })
        .collect();
    let list = changed
        .iter()
        .map(|(c, v, d)| (c.as_str(), v.as_str(), d.clone()))
        .collect();
    emit(core, id, list, None);
    if next.is_some() {
        core.helpers_wake.notify_one();
    }
}

/// A group's values from its members': on if any is on, a number the
/// average, anything else the first member's that has a reading.
fn refresh_group(core: &Arc<Core>, id: &str, s: &Settings) {
    let cat = Catalogue::get();
    let mut out: Vec<(String, String, Data)> = Vec::new();
    {
        let m = lock(&core.model);
        let Some(d) = m.devices.get(id) else { return };
        let Some(part) = d.info.parts.first() else { return };
        for pc in &part.capabilities {
            for v in d.values_of(pc) {
                let Some(def) = cat.capability(&pc.capability).and_then(|c| c.value(&v)) else {
                    continue;
                };
                let readings: Vec<&Data> = s
                    .members()
                    .iter()
                    .filter_map(|mb| {
                        m.values.get(&(
                            mb.device.clone(),
                            mb.part.clone(),
                            pc.capability.clone(),
                            v.clone(),
                        ))
                    })
                    .filter(|x| matches!(x.quality, Quality::Fresh | Quality::Stale) && !x.data.is_null())
                    .map(|x| &x.data)
                    .collect();
                let data = match def.kind {
                    _ if readings.is_empty() => Data::Null,
                    ValueType::Boolean => Data::Bool(readings.iter().any(|x| x.as_bool() == Some(true))),
                    ValueType::Number | ValueType::Integer => {
                        let nums: Vec<f64> = readings.iter().filter_map(|x| x.as_f64()).collect();
                        let avg = nums.iter().sum::<f64>() / nums.len().max(1) as f64;
                        Data::Number(if def.kind == ValueType::Integer {
                            avg.round()
                        } else {
                            (avg * 1000.0).round() / 1000.0
                        })
                    }
                    _ => readings[0].clone(),
                };
                let own = m
                    .values
                    .get(&(id.to_owned(), "main".to_owned(), pc.capability.clone(), v.clone()));
                if own.map(|x| &x.data) != Some(&data) {
                    out.push((pc.capability.clone(), v, data));
                }
            }
        }
    }
    let list = out
        .iter()
        .map(|(c, v, d)| (c.as_str(), v.as_str(), d.clone()))
        .collect();
    emit(core, id, list, None);
}

/// A schedule's or a variant's periods, each checked.
fn check_periods(w: &[Period], at: &str) -> Result<(), ApiError> {
    for (i, p) in w.iter().enumerate() {
        if p.days.is_empty() || !p.days.iter().all(|d| day_index(d).is_some()) {
            return Err(invalid(
                &format!("{at}/{i}/days"),
                "days as mon, tue, wed, thu, fri, sat, sun",
            ));
        }
        parse_time_of_day(&p.from)
            .ok_or_else(|| invalid(&format!("{at}/{i}/from"), "a time such as 07:30"))?;
        if p.to != "24:00" {
            parse_time_of_day(&p.to)
                .ok_or_else(|| invalid(&format!("{at}/{i}/to"), "a time such as 22:00"))?;
        }
    }
    Ok(())
}

/// The periods of a schedule on a local day: its variant for the most
/// specific day type that holds for the home that day, else its own.
fn periods_on(core: &Core, id: &str, s: &Settings, day: i64) -> Vec<Period> {
    let own = s.weekly.clone().unwrap_or_default();
    let Some(variants) = s.variants.as_ref().filter(|v| !v.is_empty()) else {
        return own;
    };
    let types = {
        let m = lock(&core.model);
        let home = m.device_home(id).unwrap_or(crate::model::FIRST_HOME).to_owned();
        crate::automation::calendar::day_types(core, &m, &home, &homesm_rules::Reader::default(), day, None)
    };
    types
        .iter()
        .find_map(|t| variants.iter().find(|v| v.day_type == *t))
        .map_or(own, |v| v.weekly.clone())
}

fn seconds_from(p: &Period) -> u32 {
    parse_time_of_day(&p.from).unwrap_or(0)
}

fn seconds_to(p: &Period) -> u32 {
    if p.to == "24:00" {
        86_400
    } else {
        parse_time_of_day(&p.to).unwrap_or(0)
    }
}

/// Whether a weekly schedule is on at `t`: today's periods, by today's
/// type, and yesterday's that run past midnight, by yesterday's.
fn schedule_on(core: &Core, id: &str, s: &Settings, t: i64) -> bool {
    let tz = core.device_time_zone(id);
    if s.variants.as_ref().is_none_or(Vec::is_empty) {
        return crate::hours::weekly_on(&tz, s.weekly.as_deref().unwrap_or(&[]), t);
    }
    let day = tz.local_day(t);
    let (today, yesterday) = (
        homesm_base::time::weekday(day),
        homesm_base::time::weekday(day - 1),
    );
    let now = tz.civil(t).seconds_of_day();
    let has = |p: &Period, d: u32| p.days.iter().any(|x| day_index(x) == Some(d));
    let on_today = periods_on(core, id, s, day).iter().any(|p| {
        let (f, e) = (seconds_from(p), seconds_to(p));
        has(p, today) && now >= f && (f >= e || now < e)
    });
    let from_yesterday = periods_on(core, id, s, day - 1).iter().any(|p| {
        let (f, e) = (seconds_from(p), seconds_to(p));
        f >= e && has(p, yesterday) && now < e
    });
    on_today || from_yesterday
}

#[cfg(test)]
pub(crate) fn schedule_on_for_tests(core: &Core, id: &str, s: &Settings, t: i64) -> bool {
    schedule_on(core, id, s, t)
}

#[cfg(test)]
pub(crate) fn schedule_next_for_tests(core: &Core, id: &str, s: &Settings, t: i64) -> Option<i64> {
    schedule_next(core, id, s, t)
}

/// The next instant after `t` at which a schedule may change: a period's
/// start or end, and with variants each midnight, when a day's type may
/// change its periods.
fn schedule_next(core: &Core, id: &str, s: &Settings, t: i64) -> Option<i64> {
    let tz = core.device_time_zone(id);
    let next = crate::hours::weekly_next(&tz, s.weekly.as_deref().unwrap_or(&[]), t);
    let Some(variants) = s.variants.as_ref().filter(|v| !v.is_empty()) else {
        return next;
    };
    let mut best = next;
    for v in variants {
        if let Some(n) = crate::hours::weekly_next(&tz, &v.weekly, t) {
            best = Some(best.map_or(n, |b| b.min(n)));
        }
    }
    let midnight = tz.at_day_time(tz.local_day(t) + 1, 0);
    Some(best.map_or(midnight, |b| b.min(midnight)))
}

/// The start of the period that contains `t`, in the home's time zone.
pub(crate) fn period_start(tz: &homesm_base::tz::TimeZone, period: &str, t: i64) -> i64 {
    let c = tz.civil(t);
    let day = c.days();
    match period {
        "hour" => tz.at_day_time(day, c.hour * 3600),
        "week" => {
            let wd = (homesm_base::time::weekday(day) + 6) % 7; // Monday = 0
            tz.at_day_time(day - wd as i64, 0)
        }
        "month" => tz.at_day_time(homesm_base::time::days_from_civil(c.year, c.month, 1), 0),
        "year" => tz.at_day_time(homesm_base::time::days_from_civil(c.year, 1, 1), 0),
        _ => tz.at_day_time(day, 0),
    }
}

/// The next period's start after `t`.
pub(crate) fn period_next(tz: &homesm_base::tz::TimeZone, period: &str, t: i64) -> i64 {
    let start = period_start(tz, period, t);
    let c = tz.civil(start);
    match period {
        "hour" => start + HOUR,
        "week" => tz.at_day_time(c.days() + 7, 0),
        "month" => {
            let (y, m) = if c.month == 12 {
                (c.year + 1, 1)
            } else {
                (c.year, c.month + 1)
            };
            tz.at_day_time(homesm_base::time::days_from_civil(y, m, 1), 0)
        }
        "year" => tz.at_day_time(homesm_base::time::days_from_civil(c.year + 1, 1, 1), 0),
        _ => tz.at_day_time(c.days() + 1, 0),
    }
}

// ------------------------------------------------------------------ the timer task

/// Sleeps until the next timer end, schedule change or meter period, and
/// handles it. Woken when helpers change.
async fn run(core: Arc<Core>) {
    loop {
        let now = now_ms();
        let mut next: Option<i64> = None;
        let mut due_timers = Vec::new();
        let mut due_refresh = Vec::new();
        let list: Vec<(String, Settings)> = lock(&core.helpers)
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (id, s) in &list {
            let at = match s.kind.as_str() {
                "timer" => {
                    let k = (
                        id.clone(),
                        "main".to_owned(),
                        "timer".to_owned(),
                        "state".to_owned(),
                    );
                    let running = current(&core, &k).is_some_and(|x| x.0 == Data::Text("running".into()));
                    let ends = current(
                        &core,
                        &(id.clone(), "main".into(), "timer".into(), "ends_at".into()),
                    )
                    .and_then(|x| x.0.as_str().and_then(parse_rfc3339));
                    match (running, ends) {
                        (true, Some(e)) if e <= now => {
                            due_timers.push(id.clone());
                            None
                        }
                        (true, Some(e)) => Some(e),
                        _ => None,
                    }
                }
                "schedule" => {
                    due_refresh.push(id.clone());
                    schedule_next(&core, id, s, now)
                }
                "meter" => Some(period_next(
                    &core.device_time_zone(id),
                    s.period.as_deref().unwrap_or("day"),
                    now,
                )),
                "state_time"
                | "statistics"
                | "workday"
                | "calendar_schedule"
                | alarm::KIND
                | surplus::KIND => match lock(&core.helpers).due.get(id).copied() {
                    Some(at) if at <= now => {
                        due_refresh.push(id.clone());
                        None
                    }
                    other => other,
                },
                _ => None,
            };
            if let Some(a) = at {
                next = Some(next.map_or(a, |n: i64| n.min(a)));
            }
        }
        for id in due_timers {
            finish_timer(&core, &id);
        }
        for id in due_refresh {
            refresh(&core, &id);
        }
        // Meters start a new period on their next reading; their value is
        // also set to zero at the boundary.
        for (id, s) in &list {
            if s.kind == "meter" {
                let start = period_start(
                    &core.device_time_zone(id),
                    s.period.as_deref().unwrap_or("day"),
                    now,
                );
                let stale = lock(&core.helpers)
                    .meters
                    .get(id)
                    .is_some_and(|(p, _)| *p != start);
                if stale {
                    refresh(&core, id);
                }
            }
        }
        let sleep = next.map(|n| (n - now_ms()).clamp(50, DAY)).unwrap_or(DAY) as u64;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(sleep)) => {}
            _ = core.helpers_wake.notified() => {}
            _ = core.stop.notified() => return,
        }
    }
}

fn event(core: &Arc<Core>, id: &str, capability: &str, event: &str) {
    let mid = lock(&core.model).devices.get(id).map(|d| d.module_device.clone());
    if let Some(mid) = mid {
        core.module_events(MODULE, vec![proto::Event::new(mid, "main", capability, event)]);
    }
}

fn finish_timer(core: &Arc<Core>, id: &str) {
    emit(
        core,
        id,
        vec![
            ("timer", "state", Data::Text("idle".into())),
            ("timer", "ends_at", Data::Null),
            ("timer", "remaining", Data::Null),
        ],
        None,
    );
    event(core, id, "timer", "finished");
}

// ------------------------------------------------------------------ commands

/// A command to a helper: the value changes at once. (A group's commands go
/// to its members, on the command path.)
#[allow(clippy::too_many_arguments)]
pub fn command(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: BTreeMap<String, Data>,
    cause: Cause,
) -> Result<Json, ApiError> {
    let settings = lock(&core.helpers)
        .settings
        .get(device)
        .cloned()
        .unwrap_or_default();
    // A surplus manager's values are its own: its parts take no commands.
    if settings.kind == surplus::KIND {
        return Err(invalid(
            "/command",
            "the surplus manager's parts take no commands: change its settings",
        ));
    }
    let key = |c: &str, v: &str| (device.to_owned(), part.to_owned(), c.to_owned(), v.to_owned());
    let mut readings: Vec<(&str, &str, Data)> = Vec::new();
    let mut evidence = "the helper was set";
    let mut pressed = false;
    match (capability, command) {
        // An alarm's command changes its values itself, with this cause.
        (alarm::CAP, _) => evidence = alarm::command(core, device, command, &args, &cause)?,
        ("onoff", "turn_on") => readings.push(("onoff", "on", Data::Bool(true))),
        ("onoff", "turn_off") => readings.push(("onoff", "on", Data::Bool(false))),
        ("onoff", "toggle") => {
            let on = matches!(
                current(core, &key("onoff", "on")).map(|x| x.0),
                Some(Data::Bool(true))
            );
            readings.push(("onoff", "on", Data::Bool(!on)));
        }
        ("choice", "choose") => readings.push((
            "choice",
            "option",
            args.get("option")
                .cloned()
                .ok_or_else(|| invalid("/args/option", "an option is needed"))?,
        )),
        ("number", "set_value" | "increment" | "decrement") => {
            let cur = number_of(core, &key("number", "value")).unwrap_or(0.0);
            let step = settings.step.unwrap_or(1.0);
            let mut v = match command {
                "set_value" => args
                    .get("value")
                    .and_then(Data::as_f64)
                    .ok_or_else(|| invalid("/args/value", "a number is needed"))?,
                "increment" => cur + args.get("by").and_then(Data::as_f64).unwrap_or(step),
                _ => cur - args.get("by").and_then(Data::as_f64).unwrap_or(step),
            };
            if command == "set_value"
                && (settings.min.is_some_and(|m| v < m) || settings.max.is_some_and(|m| v > m))
            {
                return Err(invalid("/args/value", "outside the helper's minimum and maximum"));
            }
            if let Some(m) = settings.min {
                v = v.max(m);
            }
            if let Some(m) = settings.max {
                v = v.min(m);
            }
            readings.push(("number", "value", Data::Number((v * 1e6).round() / 1e6)));
        }
        ("counter", "increment" | "decrement" | "reset") => {
            let cur = number_of(core, &key("counter", "count")).unwrap_or_else(|| counter_start(&settings));
            let by = args
                .get("by")
                .and_then(Data::as_f64)
                .unwrap_or(settings.step.unwrap_or(1.0));
            let mut v = match command {
                "increment" => cur + by,
                "decrement" => cur - by,
                _ => counter_start(&settings),
            };
            if let Some(m) = settings.min {
                v = v.max(m);
            }
            if let Some(m) = settings.max {
                v = v.min(m);
            }
            readings.push(("counter", "count", Data::Number(v.round())));
        }
        ("text", "set_text") => readings.push((
            "text",
            "text",
            args.get("text")
                .cloned()
                .ok_or_else(|| invalid("/args/text", "a text is needed"))?,
        )),
        ("date_time", "set") => {
            let value = settings.date_value();
            let given = args.get(value).and_then(Data::as_str).ok_or_else(|| {
                invalid(
                    &format!("/args/{value}"),
                    match value {
                        "date" => "this helper holds a date: give date",
                        "time" => "this helper holds a time of day: give time",
                        _ => "this helper holds a date and a time: give at",
                    },
                )
            })?;
            let data = match value {
                "time" => Data::Text(given.to_owned()),
                "date" => {
                    // A date is the start of its day in the home's time zone.
                    let t =
                        parse_rfc3339(given).ok_or_else(|| invalid("/args/date", "an instant is needed"))?;
                    let tz = core.device_time_zone(device);
                    Data::Text(format_rfc3339(tz.at_day_time(tz.local_day(t), 0)))
                }
                _ => {
                    let t =
                        parse_rfc3339(given).ok_or_else(|| invalid("/args/at", "an instant is needed"))?;
                    Data::Text(format_rfc3339(t))
                }
            };
            readings.push(("date_time", value, data));
        }
        ("push_button", "press") => {
            readings.push((
                "push_button",
                "last_pressed",
                Data::Text(format_rfc3339(now_ms())),
            ));
            evidence = "the button was pressed";
            pressed = true;
        }
        ("timer", "start") => {
            let now = now_ms();
            let state = current(core, &key("timer", "state")).map(|x| x.0);
            let ms = match args.get("duration").and_then(Data::as_str) {
                Some(d) => {
                    parse_duration(d).ok_or_else(|| invalid("/args/duration", "a duration such as PT10M"))?
                }
                None if state == Some(Data::Text("paused".into())) => {
                    current(core, &key("timer", "remaining"))
                        .and_then(|x| x.0.as_str().and_then(parse_duration))
                        .unwrap_or(0)
                }
                None => settings
                    .duration
                    .as_deref()
                    .and_then(parse_duration)
                    .ok_or_else(|| {
                        invalid(
                            "/args/duration",
                            "this timer has no duration of its own; give one",
                        )
                    })?,
            };
            if ms <= 0 || ms > MAX_TIMER_MS {
                return Err(invalid("/args/duration", "between a second and seven days"));
            }
            readings.push(("timer", "state", Data::Text("running".into())));
            readings.push(("timer", "ends_at", Data::Text(format_rfc3339(now + ms))));
            readings.push(("timer", "remaining", Data::Null));
            evidence = "the timer started";
        }
        ("timer", "pause") => {
            let ends =
                current(core, &key("timer", "ends_at")).and_then(|x| x.0.as_str().and_then(parse_rfc3339));
            let running =
                current(core, &key("timer", "state")).is_some_and(|x| x.0 == Data::Text("running".into()));
            if let (true, Some(e)) = (running, ends) {
                readings.push(("timer", "state", Data::Text("paused".into())));
                readings.push((
                    "timer",
                    "remaining",
                    Data::Text(format_duration((e - now_ms()).max(0))),
                ));
                readings.push(("timer", "ends_at", Data::Null));
            }
            evidence = "the timer paused";
        }
        ("timer", "cancel") => {
            readings.push(("timer", "state", Data::Text("idle".into())));
            readings.push(("timer", "ends_at", Data::Null));
            readings.push(("timer", "remaining", Data::Null));
            evidence = "the timer was cancelled";
        }
        _ => {
            return Err(ApiError::unsupported(format!(
                "this helper has no command {capability}.{command}"
            )));
        }
    }
    let mut op = Op::new("command", cause.clone(), who.person.clone());
    op.module = Some(MODULE.into());
    op.device = Some(device.into());
    op.part = Some(part.into());
    op.capability = Some(capability.into());
    op.command = Some(command.into());
    op.args = Some(json!(args));
    op.words = who.words.clone();
    // A flat's command to what the common areas share (commands.rs).
    op.asked_in = who
        .home
        .clone()
        .filter(|h| lock(&core.model).device_home(device) != Some(h.as_str()));
    let op_id = op.id.clone();
    lock(&core.ops).insert(op);
    emit(core, device, readings, Some(cause));
    if pressed {
        event(core, device, "push_button", "pressed");
    }
    core.helpers_wake.notify_one();
    crate::commands::module_operation(
        core,
        MODULE,
        proto::Operation::new(&op_id, proto::OpState::Confirmed).evidence(evidence),
    );
    let json = lock(&core.ops).get(&op_id).map(Op::json).unwrap_or(Json::Null);
    core.bus.send(
        Topic::Operations {
            person: who.person.clone(),
        },
        json.clone(),
    );
    Ok(json)
}

#[cfg(test)]
mod stretch_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods() {
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let t = parse_rfc3339("2026-11-07T11:30:00Z").unwrap();
        assert_eq!(
            format_rfc3339(period_start(&tz, "day", t)),
            "2026-11-07T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339(period_next(&tz, "day", t)),
            "2026-11-08T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339(period_start(&tz, "week", t)),
            "2026-11-02T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339(period_start(&tz, "month", t)),
            "2026-11-01T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339(period_next(&tz, "month", t)),
            "2026-12-01T00:00:00.000Z"
        );
        assert_eq!(
            format_rfc3339(period_start(&tz, "hour", t)),
            "2026-11-07T11:00:00.000Z"
        );
        assert_eq!(day_index("mon"), Some(1));
    }

    #[test]
    fn stored_settings_carry_a_format() {
        // Settings kept before formats were written read as format 1.
        let old: Stored = serde_json::from_str(r#"{"type":"choice","options":["a","b"]}"#).unwrap();
        assert_eq!(old.format, 1);
        assert_eq!(old.settings.kind, "choice");
        let s = Settings {
            kind: "counter".into(),
            step: Some(2.0),
            ..Settings::default()
        };
        let text = stored_text(&s);
        let back: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(back.format, FORMAT);
        assert_eq!(back.settings, s);
        assert!(text.contains(r#""format":1"#));
    }
}
