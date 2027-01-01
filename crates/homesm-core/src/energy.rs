//! Energy: what the home's device parts used and what it cost over a
//! period by the home's tariffs (tariffs.rs), its standing charges, and
//! estimates for parts with no meter (docs/contracts/api.md, "Energy";
//! architecture.md, "Energy").
//!
//! Worked out when asked, from the hourly statistics: an energy meter's
//! hourly sum is the energy it counted in that hour; a part with an
//! estimate has hourly rows of its time on (history.rs), which its typical
//! power turns into energy, at its brightness for a light and at its colour
//! for a colour light, and each hour it is off counts its power when off
//! when it has one; a constant estimate and a load helper count their power
//! every hour since their device was added (energy/constant.rs); an EV
//! charger counts the energy it charged. Each hour is
//! priced by the home's electricity tariff in force then: a fixed price, a
//! time-of-use band's, or the hourly price of the device a tariff names (its
//! price now, else the price it published ahead for the hour, else, for a
//! source that reports its price when it changes, its price before) through
//! the tariff's formula, at its fallback when there is none. Each part
//! counts by its role (energy/roles.rs): the consumers and chargers are
//! listed, a circuit and its plugs once; with a grid part the home's use is
//! the balance of the grid, the sun, the batteries and the cars, and what
//! the parts do not hold is everything else. Costs may be below zero at
//! negative prices. Nothing is kept here.
//!
//! One period's answer is worked out by [`answer_by`] from its bounds, by
//! day or by month; with `compare`, once more for the compared period, cut
//! at the same moment while the asked one runs, from the same read of both
//! periods' rows. A closed day of a period longer than [`MAX_HOURS`] hours
//! comes from its document (days.rs), counted by the same roles and the
//! same balance, and the person's view applies to it as to an hour. The
//! periods' arithmetic (billing cycles, the compared period, the cut,
//! months) is in `periods.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use homesm_base::Data;
use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, ok, visible_device};
use crate::core::{Core, lock};
use crate::history::{self, History, OnInput, StatRow};
use crate::model::{DeviceRec, Estimate, Model, Right, ValueKey};
use roles::{Flows, GridPart, PartRef, Role, Source};

pub use constant::LOAD;

pub mod balance;
pub mod net;
pub mod roles;
pub mod roles_api;

pub mod budget;
pub mod calibrate;
pub mod periods;
pub mod phases;
pub mod plan;
pub mod tariffs;

pub mod media;
pub mod running;

/// The longest period asked for, in days of the home's time zone.
pub const MAX_DAYS: usize = 400;
/// Parts in one answer, and parts that could be given an estimate.
pub const MAX_PARTS: usize = 500;
/// The highest typical power an estimate takes, in watts.
pub const MAX_WATTS: f64 = 10_000.0;
/// A period of at most this many hours has each of its hours in the
/// answer (`hours`): the last 24 hours, a day the clocks change.
pub const MAX_HOURS: i64 = 48;
/// A compared period may be one local day and one hour longer than the
/// period asked may be (as many hours across a change of the clocks, the
/// same dates a year before across a 29 February): it is never refused, nor
/// given fewer hours, for what the asked period is allowed.
pub const MAX_COMPARED_DAYS: usize = MAX_DAYS + 1;
pub const MAX_COMPARED_HOURS: i64 = MAX_HOURS + 1;

/// The typical power of a kind when on, offered as an estimate for a part
/// with none (docs/contracts/api.md, "Energy"). Estimates, kept few.
const TYPICAL_WATTS: [(&str, f64); 6] = [
    ("light", 8.0),
    ("tv", 80.0),
    ("fan", 40.0),
    ("air_purifier", 30.0),
    ("media_player", 15.0),
    ("speaker", 10.0),
];

/// The capability of a device that gives the electricity price per hour,
/// its part with the price now, and the value.
pub(crate) const PRICE: (&str, &str, &str) = ("electricity_price", "now", "price");
/// The hours a price device publishes ahead: its parts `hour_1` to
/// `hour_36`, each the price of the hour that many hours on.
pub const AHEAD: i64 = 36;
/// The currency of a price device that says none.
pub(crate) const PRICE_CURRENCY: &str = "EUR";
/// An EV charger's capability and its total of energy charged, counted as a
/// meter's.
const CHARGER: (&str, &str) = ("ev_charger", "energy");

/// The typical power of a kind when on, if the table has one.
pub fn typical_watts(kind: &str) -> Option<f64> {
    TYPICAL_WATTS.iter().find(|(k, _)| *k == kind).map(|(_, w)| *w)
}

fn has(d: &DeviceRec, part: &str, capability: &str) -> bool {
    d.part_capability(part, capability).is_some()
}

/// The value a part's energy into it is counted by as a meter's: its
/// energy meter's, else an EV charger's energy charged; none for a part with
/// neither.
fn meter_of(d: &DeviceRec, part: &str) -> Option<(&'static str, &'static str)> {
    if has(d, part, "energy_meter") {
        Some(("energy_meter", "imported"))
    } else if d
        .part_capability(part, CHARGER.0)
        .is_some_and(|c| c.values.iter().any(|v| v == CHARGER.1))
    {
        Some(CHARGER)
    } else {
        None
    }
}

/// Whether a part's energy can be estimated: it switches on and off and
/// measures neither power nor energy, and it is a device of the home's own
/// (not a helper, a list, another home's or the home's Energy device).
pub fn can_estimate(d: &DeviceRec, part: &str) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE | device::MODULE
    ) && has(d, part, "onoff")
        && !has(d, part, "energy_meter")
        && !has(d, part, "power_measurement")
}

/// A part's estimate as `PATCH /devices/{id}` gives it: an `EnergyEstimate`,
/// or null to remove it.
pub fn check_estimate(d: &DeviceRec, part: &str, v: &Json) -> Result<Option<Estimate>, ApiError> {
    let field = format!("/parts/{part}/estimate");
    if v.is_null() {
        return Ok(None);
    }
    let Some(o) = v.as_object().filter(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "watts" | "off_watts" | "constant"))
    }) else {
        return Err(ApiError::invalid(
            field,
            "an object with watts and, when it draws power while off, off_watts, or constant",
        ));
    };
    let watts = o
        .get("watts")
        .and_then(Json::as_f64)
        .filter(|w| w.is_finite() && *w > 0.0 && *w <= MAX_WATTS)
        .ok_or_else(|| ApiError::invalid(format!("{field}/watts"), "more than 0 and at most 10000 watts"))?;
    if let Some(e) = constant::check(d, part, o, watts)? {
        return Ok(Some(e));
    }
    if !can_estimate(d, part) {
        return Err(ApiError::invalid(
            field,
            "only a part that switches on and off and measures neither power nor energy takes an estimate",
        ));
    }
    let off_watts = match o.get("off_watts") {
        None | Some(Json::Null) => None,
        Some(x) => Some(
            x.as_f64()
                .filter(|w| w.is_finite() && (0.0..=MAX_OFF_WATTS).contains(w))
                .ok_or_else(|| ApiError::invalid(format!("{field}/off_watts"), "0 to 1000 watts"))?,
        )
        .filter(|w| *w > 0.0),
    };
    Ok(Some(Estimate {
        watts,
        off_watts,
        constant: false,
    }))
}

/// The time on a reading feeds: the `onoff` value whose hours on it
/// counts, and what it says. Only for a part whose energy can be estimated.
pub(crate) fn on_time_input(m: &Model, key: &ValueKey, data: &Data) -> Option<(i64, OnInput)> {
    let input = match (key.2.as_str(), key.3.as_str()) {
        ("onoff", "on") => OnInput::On(match data {
            Data::Bool(b) => Some(*b),
            _ => None,
        }),
        // Its brightness, as the share of white its colour draws.
        ("level", "level") => OnInput::Level(data.as_f64().map(|l| l * colour_share(m, &key.0, &key.1))),
        // A new colour or white: the brightness it is at, at that colour.
        ("color", "color") | ("color_temperature", "kelvin") => {
            let level = m
                .values
                .get(&(key.0.clone(), key.1.clone(), "level".into(), "level".into()))
                .and_then(|v| v.data.as_f64())
                .unwrap_or(100.0);
            OnInput::Level(Some(level * colour_share(m, &key.0, &key.1)))
        }
        _ => return None,
    };
    let d = m.devices.get(&key.0)?;
    if !can_estimate(d, &key.1) {
        return None;
    }
    let vid = match input {
        OnInput::On(_) => m.value_ids.get(key),
        OnInput::Level(_) => m
            .value_ids
            .get(&(key.0.clone(), key.1.clone(), "onoff".into(), "on".into())),
    };
    vid.map(|v| (*v, input))
}

/// The most a part may draw while off, in watts.
pub const MAX_OFF_WATTS: f64 = 1000.0;

/// The share of its power at white that a colour light draws at the colour
/// it shows now: the mean of its red, green and blue at full brightness, as
/// an RGB light lights one channel for green and all three for white (full
/// green a third, yellow two thirds). White (1) when it has no colour, or
/// when its colour temperature was set after its colour.
pub(crate) fn colour_share(m: &Model, device: &str, part: &str) -> f64 {
    let get = |cap: &str, value: &str| {
        m.values.get(&(
            device.to_owned(),
            part.to_owned(),
            cap.to_owned(),
            value.to_owned(),
        ))
    };
    let Some(c) = get("color", "color") else {
        return 1.0;
    };
    if get("color_temperature", "kelvin").is_some_and(|w| w.since >= c.since) {
        return 1.0;
    }
    match &c.data {
        Data::Color(col) => col.to_rgb().map_or(1.0, |(r, g, b)| {
            (f64::from(r) + f64::from(g) + f64::from(b)) / 765.0
        }),
        _ => 1.0,
    }
}

// ------------------------------------------------------------------ what is counted

/// How a part is counted.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    /// Its energy meter's hourly sums, in watt-hours.
    Meter,
    /// Its hours on times its typical power, at its level for a light (and
    /// its colour for a colour light), and its hours off times its power
    /// when off.
    Estimate {
        watts: f64,
        by_level: bool,
        off_watts: f64,
    },
    /// Its power all the time, on or off, since its device was added: a
    /// constant estimate or a load helper (energy/constant.rs).
    Constant { watts: f64 },
}

impl How {
    /// Whether its energy is estimated, not measured.
    fn estimated(&self) -> bool {
        !matches!(self, How::Meter)
    }

    /// The energy of one hour's figure: a meter's watt-hours, or hours on
    /// with the mean level while on.
    fn wh(&self, (x, mean): (f64, Option<f64>)) -> f64 {
        match self {
            How::Meter => x.max(0.0),
            How::Estimate { watts, by_level, .. } => {
                let share = if *by_level {
                    mean.unwrap_or(100.0).clamp(0.0, 100.0) / 100.0
                } else {
                    1.0
                };
                watts * x.max(0.0) * share
            }
            How::Constant { .. } => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
struct Counted {
    device: String,
    part: String,
    /// The value its hourly rows into it are kept under (`imported`, or
    /// `exported` for a part inverted); none before it had one.
    value: Option<i64>,
    /// The value of its energy out of it, for a meter that counts it.
    out: Option<i64>,
    how: How,
    /// For an energy-from-power helper: the part whose power it counts.
    counts: Option<(String, String)>,
    /// When its device was added: no power while off is counted before.
    since: i64,
    /// Its role as it counts (energy/roles.rs).
    role: Role,
    /// Asked for one device, a part with no role: why (`asked`, `phase`,
    /// `found`, `excluded`); it gives that in place of its role.
    source: Option<&'static str>,
    /// The part above it in the device tree, as set: resolved to its meter
    /// (a helper on it) and judged seen or not by the parts listed
    /// (energy/roles.rs, `tree`).
    parent: Option<PartRef>,
    /// The part it replaced, from `from_hour` on.
    replaces: Option<PartRef>,
    /// Whether the person may see it: listed, and a grid part the home's
    /// figures are given for. One they may not see is in the structure as
    /// any (the tree, the swaps, the balance), inside the rest unnamed.
    visible: bool,
    /// Counted by a net register.
    net: bool,
    /// For an energy-from-power helper on a part with a meter of its own:
    /// that meter's value. The helper counts the hours before the meter's
    /// first stored hour, and the meter the hours from it.
    until_meter: Option<i64>,
    /// It replaced another part: it counts from this hour on.
    from_hour: Option<i64>,
    /// Another part replaced it: it counts the hours before this one.
    until_hour: Option<i64>,
    /// The hour a meter was replaced in, flagged `replaced`.
    replaced_at: Option<i64>,
}

/// Per hour's start: a meter's watt-hours, or hours on and the mean level.
type Hours = BTreeMap<i64, (f64, Option<f64>)>;

/// The device that gives the electricity price per hour.
#[derive(Debug, Clone)]
struct PriceDevice {
    device: String,
    /// The value of its part `now`'s price.
    now: i64,
    /// The values of the prices it publishes ahead: part `hour_k`'s, by k.
    ahead: Vec<(i64, i64)>,
    /// Whether it publishes prices ahead (it has parts `hour_1` …): a feed
    /// by the hour. A source without them reports its price when it changes.
    feed: bool,
    /// The currency of its prices: its part `now`'s `currency`, EUR when it
    /// says none.
    currency: String,
}

/// What `gather` finds.
#[derive(Default, Clone)]
struct Found {
    counted: Vec<Counted>,
    unmetered: Vec<Json>,
    prices: Vec<PriceDevice>,
    /// The parts the person may see found and not used: waiting for their
    /// question, or excluded.
    unassigned: Vec<Json>,
    /// Whether a part of the home that counts waits for its question.
    waiting: bool,
}

/// A part that counts, before its role decides where.
struct Candidate<'a> {
    part: &'a str,
    how: How,
    /// The values into the part and out of it, as reported.
    into: (&'static str, &'static str),
    out: Option<(&'static str, &'static str)>,
    counts: Option<(String, String)>,
    until_meter: Option<i64>,
}

/// The parts of `home` that count energy or have an estimate, by role, seen
/// by `p` or not (the structure is the home's: each says whether `p` may
/// see it); those `p` may see that could have an estimate; the devices of
/// the installation (of any home: a tariff may name one) that give an
/// hourly price, by id. With `device`, only that device's parts and the
/// energy-from-power helpers that count a part of it that `p` may see, each
/// a meter like any other.
fn gather(m: &Model, p: &Principal, device: Option<&str>) -> Found {
    gather_in(m, &p.home, &|id| p.device_right(m, id) >= Right::See, device)
}

/// [`gather`] of `home` for whoever sees the devices `see` takes: a
/// person's view, or every device, for the day rollup (days.rs), whose
/// documents keep every part's figures.
fn gather_in(m: &Model, home: &str, see: &dyn Fn(&str) -> bool, device: Option<&str>) -> Found {
    let mut f = Found::default();
    let set = roles::SetRoles::of(m, home);
    let vid = |d: &str, part: &str, cap: &str, value: &str| {
        m.value_ids
            .get(&(d.to_owned(), part.to_owned(), cap.to_owned(), value.to_owned()))
            .copied()
    };
    let sees = |id: &str| see(id);
    // A home's own device is counted here (not a helper, a list or another
    // home's), whoever asks.
    let own = |d: &DeviceRec| {
        d.home == home
            && !matches!(
                d.module.as_str(),
                crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE | device::MODULE
            )
    };
    // The value of the meter a part is counted by, of its own: its energy
    // meter, or a charger's energy charged, when it is counted here.
    let own_meter = |dev: &str, part: &str| {
        m.devices
            .get(dev)
            .filter(|d| own(d))
            .and_then(|d| meter_of(d, part))
            .and_then(|(cap, value)| vid(dev, part, cap, value))
    };
    for d in m.devices.values() {
        if let Some(price) = price_device(m, d) {
            f.prices.push(price);
        }
        if d.home != home || d.module == device::MODULE {
            continue;
        }
        let visible = sees(&d.id);
        // A load helper draws its watts all the time: a consumer.
        if let Some(watts) = constant::load_watts(d) {
            if device.is_none_or(|x| x == d.id) {
                let parent = roles::stored(m, &d.id, constant::LOAD_PART).and_then(|e| e.parent.clone());
                f.counted
                    .push(constant::counted(d, constant::LOAD_PART, watts, visible, parent));
            }
            continue;
        }
        // Of the other helpers, energy from power alone counts energy that
        // no meter counted already.
        if !roles::may_count(d) {
            continue;
        }
        // A second helper on a part one counts already is found, not used.
        if roles::second_helper(m, d) {
            continue;
        }
        let mut found = Vec::new();
        if let Some(c) = roles::counts(d) {
            let counts = Some((c.device.clone(), c.part.clone()));
            if device.is_some_and(|x| x != d.id && c.device != x) {
                continue;
            }
            // A part with a meter of its own is counted by that, once: its
            // helper counts the hours before the meter's first, but for an
            // answer of the helper alone, which has all of them.
            let until_meter = (device != Some(d.id.as_str()))
                .then(|| own_meter(&c.device, &c.part))
                .flatten();
            for part in d.info.parts.iter().filter(|x| has(d, &x.part, "energy_meter")) {
                found.push(Candidate {
                    part: &part.part,
                    how: How::Meter,
                    into: ("energy_meter", "imported"),
                    out: Some(("energy_meter", "exported")),
                    counts: counts.clone(),
                    until_meter,
                });
            }
        } else {
            if device.is_some_and(|x| x != d.id) {
                continue;
            }
            for part in &d.info.parts {
                let id = part.part.as_str();
                // A charger's energy is counted as a meter's; one with an
                // energy meter of its own is counted by that, once.
                if let Some((cap, value)) = meter_of(d, id) {
                    found.push(Candidate {
                        part: id,
                        how: How::Meter,
                        into: (cap, value),
                        out: (cap == "energy_meter").then_some(("energy_meter", "exported")),
                        counts: None,
                        until_meter: None,
                    });
                } else if let Some(watts) = constant::estimate_watts(d, id) {
                    // A constant estimate: a consumer, by its own settings'
                    // parent.
                    let parent = roles::stored(m, &d.id, id).and_then(|e| e.parent.clone());
                    f.counted.push(constant::counted(d, id, watts, visible, parent));
                } else if can_estimate(d, id) {
                    let kind = d.part_kind(id);
                    match d.parts.get(id).and_then(|o| o.estimate) {
                        Some(e) => found.push(Candidate {
                            part: id,
                            how: How::Estimate {
                                watts: e.watts,
                                by_level: kind == "light" && (has(d, id, "level") || has(d, id, "color")),
                                off_watts: e.off_watts.unwrap_or(0.0),
                            },
                            into: ("onoff", "on"),
                            out: None,
                            counts: None,
                            until_meter: None,
                        }),
                        None if visible && f.unmetered.len() < MAX_PARTS => {
                            let mut u = json!({ "device": d.id, "part": id, "kind": kind });
                            if let Some(w) = typical_watts(&kind) {
                                u["suggested_watts"] = json!(w);
                            }
                            f.unmetered.push(u);
                        }
                        None => {}
                    }
                }
            }
        }
        for c in found {
            let e = roles::effective(m, d, c.part, &set);
            // A helper has the settings of the part it counts, whoever asks.
            let setting = match &c.counts {
                Some((cd, cp)) => PartRef::new(cd, cp),
                None => PartRef::new(&d.id, c.part),
            };
            // A part found and not used is named once: the part a helper
            // counts when the person may see it, else the helper.
            let named = if sees(&setting.device) {
                setting.clone()
            } else {
                PartRef::new(&d.id, c.part)
            };
            let why = match (e.source, e.found) {
                (Source::Asked, _) => Some("asked"),
                (Source::Phase, _) => Some("phase"),
                (Source::Found, _) => Some("found"),
                _ if e.excluded => Some("excluded"),
                _ => None,
            };
            if device.is_some() {
                // One device's parts, each a meter like any other.
                if !visible {
                    continue;
                }
            } else {
                if e.nowhere() {
                    f.waiting |= e.source == Source::Asked;
                    let why = match (e.source, e.found) {
                        (Source::Asked, _) => Some("question"),
                        (Source::Found, Some(w)) => Some(w),
                        (Source::Phase, _) => None,
                        _ => Some("excluded"),
                    };
                    let listed = f
                        .unassigned
                        .iter()
                        .any(|u| u["device"] == named.device.as_str() && u["part"] == named.part.as_str());
                    if let Some(why) = why
                        && sees(&named.device)
                        && !listed
                        && f.unassigned.len() < MAX_PARTS
                    {
                        f.unassigned
                            .push(json!({ "device": named.device, "part": named.part, "why": why }));
                    }
                    continue;
                }
                // A part the person may not see is in the structure too: in
                // the answer, inside the rest without a name.
                match e.role {
                    Some(r) if r.electric() => {}
                    _ => continue,
                }
            }
            let role = e.role.unwrap_or(Role::Consumer);
            let (mut into, mut out) = (
                vid(&d.id, c.part, c.into.0, c.into.1),
                c.out.and_then(|o| vid(&d.id, c.part, o.0, o.1)),
            );
            if e.invert && c.out.is_some() {
                std::mem::swap(&mut into, &mut out);
            }
            // A meter replaced: for a helper, of the part it counts.
            let swap = roles::stored(m, &setting.device, &setting.part);
            let replaces = swap.and_then(|s| s.replaces.as_ref());
            let other = replaces.filter(|s| s.device != setting.device || s.part != setting.part);
            f.counted.push(Counted {
                device: d.id.clone(),
                part: c.part.to_owned(),
                value: into,
                out,
                how: c.how,
                counts: c.counts,
                since: d.added,
                role,
                // Asked for one device, a part that counts nowhere gives why
                // in place of a role, an excluded one too.
                source: if device.is_some() && (e.role.is_none() || e.excluded) {
                    why
                } else {
                    None
                },
                parent: e.parent,
                replaces: other.map(|s| PartRef::new(&s.device, &s.part)),
                visible,
                net: roles::net(d, c.part),
                until_meter: c.until_meter,
                from_hour: other.map(|s| roles::hour_of(s.at)),
                until_hour: swap.and_then(|s| s.until).map(roles::hour_of),
                replaced_at: replaces.map(|s| roles::hour_of(s.at)),
            });
        }
    }
    f
}

/// A device that gives the electricity price per hour, as such: one with
/// the capability on its part `now` and its value.
fn price_device(m: &Model, d: &DeviceRec) -> Option<PriceDevice> {
    let vid = |part: &str, value: &str| {
        m.value_ids
            .get(&(
                d.id.clone(),
                part.to_owned(),
                PRICE.0.to_owned(),
                value.to_owned(),
            ))
            .copied()
    };
    if !has(d, PRICE.1, PRICE.0) {
        return None;
    }
    let now = vid(PRICE.1, PRICE.2)?;
    let ahead = (1..=AHEAD)
        .filter_map(|k| vid(&format!("hour_{k}"), PRICE.2).map(|v| (k, v)))
        .collect();
    let currency = m
        .values
        .get(&(d.id.clone(), PRICE.1.into(), PRICE.0.into(), "currency".into()))
        .and_then(|v| match &v.data {
            Data::Text(c) if !c.is_empty() => Some(c.to_ascii_uppercase()),
            _ => None,
        })
        .unwrap_or_else(|| PRICE_CURRENCY.to_owned());
    Some(PriceDevice {
        device: d.id.clone(),
        now,
        ahead,
        feed: d
            .info
            .parts
            .iter()
            .any(|x| x.part.starts_with("hour_") && has(d, &x.part, PRICE.0)),
        currency,
    })
}

/// The devices that give the electricity price per hour, by id: of any
/// home, as a tariff may name one (`gather`'s).
fn price_devices(m: &Model, _home: &str) -> Vec<PriceDevice> {
    m.devices.values().filter_map(|d| price_device(m, d)).collect()
}

// ------------------------------------------------------------------ the period

/// What `GET /energy` is asked.
#[derive(Deserialize, Default)]
pub(crate) struct EnergyQuery {
    pub(crate) period: Option<String>,
    pub(crate) group: Option<String>,
    pub(crate) compare: Option<String>,
    pub(crate) at: Option<String>,
    pub(crate) from: Option<String>,
    pub(crate) to: Option<String>,
    pub(crate) device: Option<String>,
    pub(crate) include: Option<String>,
}

/// What `include` may add to the answer, a name a line.
// Kept as written: rustfmt would pack the names away from their comments.
#[rustfmt::skip]
const INCLUDE: &[&str] = &[
    // Energy and cost per room (energy/rooms.rs).
    "rooms",
    // The morning's solar forecast of the day (energy/forecast.rs).
    "forecast",
];

/// The longest `include`, in characters.
const MAX_INCLUDE: usize = 200;

/// What `include` asks to add: names separated by commas; a name not in
/// [`INCLUDE`], or a list longer than [`MAX_INCLUDE`], is refused.
fn included(q: Option<&str>) -> Result<std::collections::BTreeSet<&'static str>, ApiError> {
    let refused = |msg: String| {
        let mut e = ApiError::bad_request(msg);
        e.field = Some("/include".into());
        e
    };
    if q.is_some_and(|s| s.chars().count() > MAX_INCLUDE) {
        return Err(refused(format!("include: at most {MAX_INCLUDE} characters")));
    }
    let mut out = std::collections::BTreeSet::new();
    for x in q
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|x| !x.is_empty())
    {
        let Some(k) = INCLUDE.iter().find(|k| **k == x) else {
            return Err(refused(format!(
                "include: no such value {x:?}; one of {}",
                INCLUDE.join(", ")
            )));
        };
        out.insert(*k);
    }
    Ok(out)
}

fn instant(field: &str, s: &str) -> Result<i64, ApiError> {
    parse_rfc3339(s).ok_or_else(|| ApiError::invalid(field, "an RFC 3339 instant is needed"))
}

/// The period asked for: a day, week, month, year or billing cycle (from
/// the home's billing day) of the home's time zone that holds `at`, or
/// `from` to `to` in whole hours.
fn bounds(tz: &TimeZone, q: &EnergyQuery, now: i64, billing_day: u32) -> Result<periods::Period, ApiError> {
    match (&q.from, &q.to) {
        (Some(f), Some(t)) => {
            let from = instant("/from", f)?;
            let to = instant("/to", t)?;
            if to <= from {
                return Err(ApiError::invalid("/to", "must be after from"));
            }
            // Whole hours: statistics are hourly.
            let from = from - from.rem_euclid(HOUR);
            let to = to + (HOUR - to.rem_euclid(HOUR)) % HOUR;
            Ok(periods::chosen(from, to))
        }
        (Some(_), None) => Err(ApiError::invalid("/to", "a period with from needs to")),
        (None, Some(_)) => Err(ApiError::invalid("/from", "a period with to needs from")),
        (None, None) => {
            let at =
                q.at.as_deref()
                    .map(|a| instant("/at", a))
                    .transpose()?
                    .unwrap_or(now);
            let kind = periods::Kind::parse(q.period.as_deref().unwrap_or("day"), billing_day)
                .ok_or_else(|| ApiError::invalid("/period", "day, week, month, year or billing"))?;
            Ok(periods::holding(tz, kind, at))
        }
    }
}

/// The midnights of the days of `from` to `to` that have begun by `now`,
/// in the home's time zone; at most [`MAX_DAYS`] days.
fn days_of(tz: &TimeZone, from: i64, to: i64, now: i64) -> Result<Vec<i64>, ApiError> {
    days_within(tz, from, to, now, MAX_DAYS)
        .ok_or_else(|| ApiError::invalid("/to", "a period of at most 400 days"))
}

/// [`days_of`] for a period of at most `most` local days; none past them.
fn days_within(tz: &TimeZone, from: i64, to: i64, now: i64, most: usize) -> Option<Vec<i64>> {
    let first = tz.local_day(from);
    let last = tz.local_day(to - 1);
    if last - first >= most as i64 {
        return None;
    }
    Some(
        (first..=last)
            .map(|d| tz.at_day_time(d, 0))
            .take_while(|s| *s <= now && *s < to)
            .collect(),
    )
}

// ------------------------------------------------------------------ the work

/// What the answer is worked out from.
#[derive(Default)]
struct Work {
    from: i64,
    to: i64,
    /// The midnights of the days that have begun.
    days: Vec<i64>,
    /// The home's electricity tariffs, with what they price by; none
    /// without any, and no cost then.
    pricing: Option<tariffs::Pricing>,
    /// The home's `electricity_export` tariffs, which returned energy is
    /// credited at; none without any, and no credit then.
    export: Option<tariffs::Pricing>,
    /// Every part counted, with its energy into it each hour: the consumers
    /// and chargers listed, and the parts of the home's balance.
    parts: Vec<(Counted, Hours)>,
    /// Each part's energy out of it each hour, as `parts` are ordered; none
    /// for one that gives none out, or left out.
    outs: Vec<Hours>,
    /// A grid part's energy each 5 minutes, into it and out of it, as
    /// `parts` are ordered; empty where its 5-minute rows are not read.
    steps: Vec<BTreeMap<i64, (f64, f64)>>,
    /// The flags of each part's hours, as `parts` are ordered: a meter's
    /// rows' (history.rs, [`history::flag`]); none for one left out.
    flags: Vec<BTreeMap<i64, u32>>,
    unmetered: Vec<Json>,
    /// The parts found and not used that the person may see.
    unassigned: Vec<Json>,
    one_device: bool,
    /// Where each part is and whether the asker sees it named: the rooms
    /// with `include=rooms`, and the parts left out of `parts`.
    rooms: Option<rooms::Snapshot>,
    /// The grid's parts counted apart, each way on its own (`phases_apart`).
    apart: bool,
    /// A part of the home waits for its question.
    waiting: bool,
    /// Now: no power while off is counted after it.
    now: i64,
    /// The batteries' levels and capacities, the grid's carbon intensity and
    /// the balance parts' 5-minute steps, for the home's balance
    /// (energy/balance.rs).
    balance: balance::Read,
    /// In a flat of a building, the building's sun it took, by hour and by
    /// 5-minute step (energy/sharing.rs): its balance's sun, not its grid's.
    shared: sharing::Shares,
    /// Gas and water (energy/media.rs).
    media: media::Media,
    /// The hours priced by their quarter hours, and the grid's low-carbon
    /// share (quarters.rs).
    quarters: Arc<quarters::Read>,
    /// The capacity fee of the period (capacity.rs), for someone who may
    /// see a grid part.
    capacity: Option<capacity::Capacity>,
    /// Only what [`span_figures`] reads is worked out: the home's
    /// `measured_wh`, `estimated_wh`, `energy_cost` and `currency`, and the
    /// parts listed; no day, hour, balance, flag or total beside them.
    lean: bool,
}

/// The prices of a price device, hour by hour.
#[derive(Debug, Clone, Default)]
struct Hourly {
    /// Each hour's price: the mean of its part `now`'s price in the hour,
    /// else the price it published ahead for the hour.
    by: BTreeMap<i64, f64>,
    /// For a source that reports its price when it changes: its price at the
    /// end of each hour it reported one, which holds until it changes.
    carried: Option<BTreeMap<i64, f64>>,
}

impl Hourly {
    /// The price of the hour that starts at `hour`, if the device gives one.
    fn at(&self, hour: i64) -> Option<f64> {
        self.by.get(&hour).copied().or_else(|| {
            self.carried
                .as_ref()
                .and_then(|c| c.range(..hour).next_back().map(|(_, p)| *p))
        })
    }
}

/// `x` to `digits` decimals; a cost a little below 0 that rounds to 0 is 0,
/// not -0.
fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    let r = (x * f).round() / f;
    if r == 0.0 { 0.0 } else { r }
}

/// A part's energy in each hour from `from` to before `to`: what its meter
/// counted, or its estimate for its time on, and, with a power when off,
/// that power for the rest of each hour since its device was added, up to
/// `now`; a constant estimate's or a load helper's power, all of each hour
/// since its device was added, up to `now` (energy/constant.rs).
fn hourly_wh(c: &Counted, hours: &Hours, from: i64, to: i64, now: i64) -> Vec<(i64, f64)> {
    if let How::Constant { watts } = c.how {
        return constant::hours(watts, c.since, from, to, now);
    }
    let mut out: BTreeMap<i64, f64> = hours.range(from..to).map(|(&h, &x)| (h, c.how.wh(x))).collect();
    if let How::Estimate { off_watts, .. } = c.how
        && off_watts > 0.0
    {
        // Of each hour of the period, the part since its device was added
        // and before now, less its time on.
        for (hour, span) in constant::shares(c.since, from, to, now) {
            let on = hours.get(&hour).map_or(0.0, |x| x.0);
            *out.entry(hour).or_insert(0.0) += off_watts * (span - on).max(0.0);
        }
    }
    out.into_iter().collect()
}

/// The instants from `a` to before `b`, empty when `b` is not after `a`: a
/// span that ends before it starts (a swap stored backwards) counts
/// nothing, and a `BTreeMap::range` of it never panics.
pub(crate) fn span(a: i64, b: i64) -> std::ops::Range<i64> {
    a..b.max(a)
}

/// The first whole hour of UTC at or after `t`: a period of a home whose
/// day begins on a half hour has its hours from there, as statistics are
/// kept by the whole hours of UTC.
fn first_hour(t: i64) -> i64 {
    t + (HOUR - t.rem_euclid(HOUR)) % HOUR
}

/// The starts of the hours of a short period that have begun by now; none
/// for a period longer than `most` hours.
fn hours_of_period(w: &Work, most: i64) -> Vec<i64> {
    if w.to - w.from > most * HOUR {
        return Vec::new();
    }
    let first = first_hour(w.from);
    (0..most)
        .map(|i| first + i * HOUR)
        .take_while(|h| *h < w.to && *h <= w.now)
        .collect()
}

/// Each hour's price by the tariff in force, worked out once; the hours
/// with energy a device tariff priced at its fallback, and those before the
/// first tariff, which have no price.
struct HourPrices<'a> {
    pricing: Option<&'a tariffs::Pricing>,
    fixed: std::collections::BTreeSet<i64>,
    unpriced: std::collections::BTreeSet<i64>,
    memo: HashMap<i64, Option<(f64, bool)>>,
    /// The hours priced by their quarter hours (quarters.rs), and those
    /// with energy so priced.
    quarters: &'a quarters::Read,
    by_quarters: std::collections::BTreeSet<i64>,
}

impl HourPrices<'_> {
    /// What `e` Wh cost in the hour at `hour`, at that hour's price, or by
    /// its quarter hours' prices for the meter of the value `value` where
    /// they differ (quarters.rs): an hour without energy costs nothing,
    /// whatever its price.
    fn cost(&mut self, value: Option<i64>, hour: i64, e: f64) -> f64 {
        if e <= 0.0 {
            return 0.0;
        }
        let Some(p) = self.pricing else {
            return 0.0;
        };
        let price = *self.memo.entry(hour).or_insert_with(|| p.at(hour));
        match price {
            Some((_, true)) => {
                self.fixed.insert(hour);
            }
            None => {
                self.unpriced.insert(hour);
            }
            _ => {}
        }
        price.map_or(0.0, |(x, _)| {
            let by = self.quarters.cost(value, hour, e, x);
            if by.is_some() {
                self.by_quarters.insert(hour);
            }
            by.unwrap_or(e / 1000.0 * x)
        })
    }
}

/// The export price of the hour at `hour` that returned energy is credited
/// at (`grid.credit`): the export tariff in force that local day, a `share`
/// of that hour's import price as the answer prices it; none without an
/// export tariff in force. `solar.saved` takes the sun's returned energy at
/// it too.
fn export_price(w: &Work, hour: i64) -> Option<f64> {
    w.export.as_ref()?.export_at(hour, || {
        w.pricing.as_ref().and_then(|p| p.at(hour)).map(|(x, _)| x)
    })
}

/// The standing charges of the days `days` begun (midnights) of the
/// electricity tariffs `list`, the import's and the export's together
/// (`fixed_cost`), and the days with one of either (`days_charged`); none
/// while no tariff of them has one.
fn standing_of(list: &[&tariffs::Pricing], days: &[i64]) -> Option<(f64, usize)> {
    let each: Vec<(f64, usize)> = list
        .iter()
        .filter_map(|p| p.standing(&p.local_days(days)))
        .collect();
    if each.is_empty() {
        return None;
    }
    let charged = days
        .iter()
        .filter(|d| {
            list.iter().any(|p| {
                p.standing(&p.local_days(std::slice::from_ref(*d)))
                    .is_some_and(|(_, n)| n > 0)
            })
        })
        .count();
    Some((each.iter().map(|x| x.0).sum(), charged))
}

/// One listed part's energy and cost over the period, slot by slot: each
/// hour from the hourly rows, each closed day from its document.
#[derive(Default)]
struct Figures {
    wh: f64,
    cost: f64,
    /// With the home's balance pricing it: its energy from the sun, and its
    /// cost at the grid's import price (energy/balance.rs).
    sun: f64,
    at_grid: f64,
    /// `(start, Wh, cost)`, oldest first.
    hours: Vec<(i64, f64, f64)>,
    /// What it gave out.
    out: f64,
}

// ------------------------------------------------------------------ the home's structure and balance

/// The home's structure from every part counted, whoever asks
/// (energy/roles.rs): the meters parents name (a helper on a part), the
/// chains of replacements, and each part with its role and its parent
/// resolved, for nesting within a role.
struct Structure {
    meters: roles::Meters,
    swaps: roles::Swaps,
    roles_of: Vec<(PartRef, Role, Option<PartRef>)>,
}

impl Structure {
    fn of(parts: &[(Counted, Hours)]) -> Structure {
        let at_of = |c: &Counted| PartRef::new(&c.device, &c.part);
        let counted: Vec<Option<PartRef>> = parts
            .iter()
            .map(|(c, _)| c.counts.as_ref().map(|(d, p)| PartRef::new(d, p)))
            .collect();
        let meters = roles::Meters::of(
            parts
                .iter()
                .zip(&counted)
                .map(|((c, _), k)| (at_of(c), k.as_ref())),
        );
        let swaps = roles::Swaps::of(
            parts
                .iter()
                .zip(&counted)
                .map(|((c, _), k)| (at_of(c), c.replaces.as_ref(), c.from_hour, k.is_some())),
            &meters,
        );
        let roles_of = parts
            .iter()
            .map(|(c, _)| (at_of(c), c.role, c.parent.as_ref().map(|p| meters.resolve(p))))
            .collect();
        Structure {
            meters,
            swaps,
            roles_of,
        }
    }

    /// Nesting within a role, through the chains of replacements.
    fn nesting(&self) -> roles::RoleNesting<'_> {
        roles::RoleNesting::of(&self.roles_of, &self.swaps)
    }
}

/// The parts of the home's balance by role, by their place among the parts.
struct RoleParts {
    grid: Vec<usize>,
    solar: Vec<usize>,
    battery: Vec<usize>,
    chargers: Vec<usize>,
    homes: Vec<usize>,
}

impl RoleParts {
    fn of(parts: &[(Counted, Hours)]) -> RoleParts {
        let of = |r: Role| -> Vec<usize> { (0..parts.len()).filter(|&k| parts[k].0.role == r).collect() };
        RoleParts {
            grid: of(Role::Grid),
            solar: of(Role::Solar),
            battery: of(Role::Battery),
            chargers: of(Role::Charger),
            homes: of(Role::Home),
        }
    }

    /// The parts of the balance, grid parts first.
    fn all(&self) -> Vec<usize> {
        self.grid
            .iter()
            .chain(&self.solar)
            .chain(&self.battery)
            .chain(&self.chargers)
            .chain(&self.homes)
            .copied()
            .collect()
    }
}

/// The home's figures of one hour by its roles.
#[derive(Debug, Clone, Copy, Default)]
struct HourFig {
    /// The home's use: the balance with a grid part, else what its home
    /// parts counted.
    used: f64,
    drawn: f64,
    returned: f64,
    produced: f64,
    charged: f64,
    discharged: f64,
    /// Given back by the cars.
    from_car: f64,
    /// What the home parts counted, at their top level.
    meter: f64,
    /// Netted across several grid parts in the hour.
    netted: bool,
    /// The one meter (its value) the energy drawn is, whose quarter hours
    /// may price it; none when drawn through several.
    by: Option<i64>,
    /// Of what was drawn, what the public grid gave: in a flat of a
    /// building, less the building's sun it took (energy/sharing.rs).
    public: f64,
}

/// The home's figures of the hour `h` from each part's energy into it
/// (`ins`) and out of it (`outs`), each role's top level (`nesting`): drawn
/// from and returned to the grid netted across its grid parts (by 5-minute
/// step where those rows are read, each way on its own with
/// `phases_apart`), the sun, the batteries and the cars, and the home's use
/// by the balance; without a grid part (`with_grid` false), what the home
/// parts counted. `GET /energy`'s and a closed day's one balance.
fn balance_hour(
    w: &Work,
    rp: &RoleParts,
    nesting: &roles::RoleNesting<'_>,
    h: i64,
    ins: &[BTreeMap<i64, f64>],
    outs: &[BTreeMap<i64, f64>],
    with_grid: bool,
) -> HourFig {
    let at = |m: &BTreeMap<i64, f64>| m.get(&h).copied().unwrap_or(0.0);
    let top = |k: &&usize| !nesting.inside(**k, h);
    let into = |ks: &[usize]| ks.iter().filter(top).map(|&k| at(&ins[k])).sum::<f64>();
    let out_of = |ks: &[usize]| ks.iter().filter(top).map(|&k| at(&outs[k])).sum::<f64>();
    let meter = into(&rp.homes);
    // The meter whose energy the drawn energy is: the one part of the grid
    // (or of the home) with energy in the hour.
    let by: Vec<usize> = (if with_grid { &rp.grid } else { &rp.homes })
        .iter()
        .filter(top)
        .filter(|&&k| at(&ins[k]) != 0.0 || at(&outs[k]) != 0.0)
        .copied()
        .collect();
    let by = match by.as_slice() {
        [k] if w.parts[*k].0.how == How::Meter => w.parts[*k].0.value,
        _ => None,
    };
    if !with_grid {
        return HourFig {
            used: meter,
            drawn: meter,
            public: meter,
            meter,
            by,
            ..HourFig::default()
        };
    }
    let parts: Vec<GridPart> = rp
        .grid
        .iter()
        .filter(top)
        .map(|&k| {
            let (d, r) = (at(&ins[k]), at(&outs[k]));
            GridPart {
                drawn: d,
                returned: r,
                steps: w
                    .steps
                    .get(k)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| roles::steps_of(h, d, r, s)),
            }
        })
        .collect();
    let (drawn, returned, netted) = roles::grid_hour(&parts, w.apart);
    let public = (drawn - w.shared.hour(h).0).max(0.0);
    let flows = Flows {
        drawn,
        returned,
        produced: out_of(&rp.solar),
        charged: into(&rp.battery),
        discharged: out_of(&rp.battery),
        from_car: out_of(&rp.chargers),
    };
    HourFig {
        used: flows.home(),
        drawn,
        returned,
        produced: flows.produced,
        charged: flows.charged,
        discharged: flows.discharged,
        from_car: flows.from_car,
        meter,
        netted,
        by,
        public,
    }
}

/// Each part's energy by hour, a part by its place.
type ByHour = Vec<BTreeMap<i64, f64>>;

/// Each part's energy each hour of `w` into it and out of it (from `from`
/// to before `to`), but in the hours `skip` takes (a closed day's, from its
/// document).
fn ins_outs(w: &Work, from: i64, to: i64, skip: impl Fn(i64) -> bool) -> (ByHour, ByHour) {
    let ins = w
        .parts
        .iter()
        .map(|(c, h)| {
            hourly_wh(c, h, from, to, w.now)
                .into_iter()
                .filter(|(t, _)| !skip(*t))
                .collect()
        })
        .collect();
    let outs = (0..w.parts.len())
        .map(|k| {
            w.outs
                .get(k)
                .map(|h| {
                    h.range(from..to)
                        .filter(|(t, _)| !skip(**t))
                        .map(|(&t, &(x, _))| (t, x.max(0.0)))
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    (ins, outs)
}

// ------------------------------------------------------------------ the answer

/// The answer by day.
#[cfg(test)]
fn answer(w: &Work) -> Json {
    answer_by(w, None, MAX_HOURS)
}

/// The answer for a period, by day, or with `months` (its local calendar
/// months, [`periods::months`]) by month, `days` then empty; with its
/// hours for a period of at most `most_hours` hours.
#[cfg(test)]
fn answer_by(w: &Work, months: Option<&[(i64, i64)]>, most_hours: i64) -> Json {
    let sum = days::Sum::of(w.parts.iter().map(|(c, _)| c), w.days.len());
    answer_with(w, sum, months, most_hours)
}

/// [`answer_by`] with the closed days `sum` holds from their documents
/// (days.rs), the other days from the hourly rows of `w`. The structure is
/// the home's, from every part whoever asks (energy/roles.rs): a parent
/// names the meter of a part (the helper that counts it), a child follows
/// its parent's chain of replacements hour by hour, and so does nesting
/// within a role; what the person may see applies last, to what is shown,
/// slot by slot (each hour of the rows, each closed day, whose tree does
/// not change within it). A closed day's home figures are its document's,
/// worked out by the same balance ([`balance_hour`]).
fn answer_with(w: &Work, sum: days::Sum, months: Option<&[(i64, i64)]>, most_hours: i64) -> Json {
    answer_traced(w, sum, months, most_hours, None)
}

/// [`answer_with`], and with `trace` (a lean answer of a day's hours from
/// the rows, `GET /energy`'s figures for a usual, energy/usual_days.rs)
/// what each hour adds to its figures, in the order they are added.
fn answer_traced(
    w: &Work,
    sum: days::Sum,
    months: Option<&[(i64, i64)]>,
    most_hours: i64,
    mut trace: Option<&mut usual_days::DayHours>,
) -> Json {
    let n = w.days.len();
    let hour_starts = hours_of_period(w, most_hours);
    let hn = hour_starts.len();
    let day_of = |hour: i64| w.days.partition_point(|s| *s <= hour).checked_sub(1);
    let hour_at = |hour: i64| hour_starts.binary_search(&hour).ok();
    let held = |hour: i64| day_of(hour).is_some_and(|i| sum.holds(i));
    // The local calendar month of an instant of the period, for the one
    // order of addition (days.rs, `ByMonth`): a month's days first, then the
    // months.
    let month_at = |t: i64| sum.month_of(day_of(t).unwrap_or(0));
    let pricing = w.pricing.as_ref();
    let mut prices = HourPrices {
        pricing,
        fixed: std::collections::BTreeSet::new(),
        unpriced: std::collections::BTreeSet::new(),
        memo: HashMap::new(),
        quarters: &w.quarters,
        by_quarters: std::collections::BTreeSet::new(),
    };
    // Each part's energy each hour of the rows, into it and out of it; a
    // closed day's comes from its document.
    let (ins, outs) = ins_outs(w, w.from, w.to, held);
    // A closed day's figures of part `k`.
    let closed = |k: usize| -> Vec<(usize, days::PartFig)> {
        (0..n)
            .filter_map(|i| sum.day(i).and_then(|d| d.part(k)).map(|f| (i, f)))
            .collect()
    };
    let st = Structure::of(&w.parts);
    let nesting = st.nesting();
    let rp = RoleParts::of(&w.parts);
    // The home's balance, day by day (energy/balance.rs): with a solar or a
    // battery part, a part's energy is priced at what the home paid each
    // hour.
    let worked = balance::work_out(w, (&ins, &outs), &sum, &rp, &nesting);
    let at_of = |c: &Counted| PartRef::new(&c.device, &c.part);
    // The device tree: the parts that use energy (consumers and chargers),
    // or every part of one device; each with its slots of energy, oldest
    // first: the hours of the rows and the closed days.
    let in_tree: Vec<usize> = (0..w.parts.len())
        .filter(|&k| w.one_device || w.parts[k].0.role.uses())
        .collect();
    let slots_of = |k: usize| -> Vec<(i64, f64, Option<f64>)> {
        let mut out: Vec<(i64, f64, Option<f64>)> = ins[k]
            .iter()
            .filter(|(_, e)| **e > 0.0)
            .map(|(t, e)| (*t, *e, None))
            .collect();
        for (i, f) in closed(k) {
            let e = f.measured + f.estimated;
            if e > 0.0 {
                out.push((w.days[i], e, Some(f.cost)));
            }
        }
        out.sort_by_key(|x| x.0);
        out
    };
    let slots: Vec<Vec<(i64, f64, Option<f64>)>> = in_tree.iter().map(|&k| slots_of(k)).collect();
    let nodes: Vec<roles::Node> = in_tree
        .iter()
        .zip(&slots)
        .map(|(&k, s)| {
            let c = &w.parts[k].0;
            roles::Node {
                at: at_of(c),
                parent: c.parent.as_ref().map(|p| st.meters.resolve(p)),
                hours: s.iter().map(|(t, e, _)| (*t, *e)).collect(),
                estimated: c.how.estimated(),
            }
        })
        .collect();
    let shown: Vec<bool> = in_tree.iter().map(|&k| w.parts[k].0.visible).collect();
    // The period's last hour that has begun.
    let end = roles::hour_of(w.to.min(w.now + 1).saturating_sub(1).max(w.from));
    let levels = roles::Tree::of(&nodes, &st.swaps).view(&shown, end);
    // The parts listed: those of the tree the person may see, each with its
    // node.
    let listed: Vec<(usize, usize)> = in_tree
        .iter()
        .enumerate()
        .filter(|(i, _)| shown[*i])
        .map(|(i, &k)| (k, i))
        .collect();
    let figs: Vec<Figures> = listed
        .iter()
        .map(|&(k, i)| {
            let mut f = Figures::default();
            let meter = &w.parts[k].0;
            let value = (meter.how == How::Meter).then_some(meter.value).flatten();
            let mut by = days::ByMonth::<4>::default();
            for &(t, e, cost) in &slots[i] {
                let mut c = cost.unwrap_or_else(|| prices.cost(value, t, e));
                let (mut grid, mut sun) = (c, 0.0);
                if let Some((s, paid, at_grid)) = worked
                    .as_ref()
                    .and_then(|b| b.priced(w, &sum, k, (t, e), cost.is_some()))
                {
                    (sun, c, grid) = (s, paid, at_grid);
                }
                by.add(month_at(t), [e, c, grid, sun]);
                f.hours.push((t, e, c));
            }
            [f.wh, f.cost, f.at_grid, f.sun] = by.sum();
            // What came out of it: the rows' hours and the closed days, in
            // time order.
            let mut out: Vec<(i64, f64)> = outs[k]
                .iter()
                .map(|(t, x)| (*t, *x))
                .chain(closed(k).into_iter().map(|(i, x)| (w.days[i], x.out)))
                .collect();
            out.sort_by_key(|x| x.0);
            let mut by = days::ByMonth::<1>::default();
            for (t, x) in out {
                by.add(month_at(t), [x]);
            }
            [f.out] = by.sum();
            f
        })
        .collect();
    if let Some(t) = trace.as_deref_mut() {
        t.priced = pricing.is_some();
        t.parts = listed
            .iter()
            .zip(&figs)
            .map(|(&(k, i), f)| {
                let c = &w.parts[k].0;
                usual_days::HourPart {
                    device: c.device.clone(),
                    part: c.part.clone(),
                    counts: c.counts.clone(),
                    named: w.one_device || w.rooms.as_ref().is_none_or(|s| s.named(&c.device)),
                    estimated: nodes[i].estimated,
                    hours: f
                        .hours
                        .iter()
                        .enumerate()
                        .map(|(y, &(h, e, cost))| (h, e, cost, levels[i].top.get(y).copied().unwrap_or(true)))
                        .collect(),
                    out_from: outs[k].iter().find(|(_, x)| **x > 0.0).map(|(t, _)| *t),
                    below_from: levels[i].first_below,
                }
            })
            .collect();
    }
    // The top level as the person sees it: a circuit and the plugs below it
    // count once, each slot a part is at the top for them.
    let (mut day_measured, mut day_estimated, mut day_cost) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    let (mut hour_measured, mut hour_estimated) = (vec![0.0; hn], vec![0.0; hn]);
    // The top level's sun and cost at the grid's price, by the balance.
    let (mut top_sun, mut top_at_grid) = (0.0, 0.0);
    // Each listed part's energy and cost in the slots it counts at the top:
    // what the rooms take (review nit 8).
    let mut tops: Vec<(f64, f64)> = vec![(0.0, 0.0); figs.len()];
    // The period's measured, estimated and cost, each part's months first;
    // and each month's at its first day, for the months without the home's
    // figures.
    let mut whole = days::ByMonth::<3>::default();
    let firsts: Vec<(i64, usize)> = (0..n).map(|j| (sum.month_of(j), j)).collect();
    let mut placed = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
    let mut place = |ended: Option<(i64, [f64; 3])>| {
        if let Some((m, x)) = ended
            && let Some(&(_, j)) = firsts.iter().find(|f| f.0 == m)
        {
            for (a, b) in placed.iter_mut().zip(x) {
                a[j] += b;
            }
        }
    };
    for (x, f) in figs.iter().enumerate() {
        let i = listed[x].1;
        let est = nodes[i].estimated;
        let mut top = days::ByMonth::<2>::default();
        for (y, &(h, e, c)) in f.hours.iter().enumerate() {
            if !levels[i].top.get(y).copied().unwrap_or(true) {
                continue;
            }
            let m = month_at(h);
            top.add(m, [e, c]);
            place(whole.add(m, if est { [0.0, e, c] } else { [e, 0.0, c] }));
            if let Some(j) = hour_at(h) {
                if est {
                    hour_estimated[j] += e;
                } else {
                    hour_measured[j] += e;
                }
            }
            if let Some(j) = day_of(h) {
                if est {
                    day_estimated[j] += e;
                } else {
                    day_measured[j] += e;
                }
                day_cost[j] += c;
            }
        }
        place(whole.end());
        let [top_wh, top_cost] = top.sum();
        tops[x] = (top_wh, top_cost);
        // Its sun and cost at the grid's price at the top, by its energy
        // there.
        if f.wh > 0.0 {
            top_sun += f.sun * top_wh / f.wh;
            top_at_grid += f.at_grid * top_wh / f.wh;
        }
    }
    let [mut measured, mut estimated, mut energy_cost] = whole.sum();
    let (top_measured, top_estimated, top_cost) = (measured, estimated, energy_cost);
    // The home's figures: from its grid parts, else from its home parts,
    // for someone who may see one, and never for one device; each role's
    // sums take its top level, hour by hour (a part below a part of its own
    // role is inside it).
    let seen = |r: Role| w.parts.iter().any(|(c, _)| c.role == r && c.visible);
    let with_grid = !w.one_device && seen(Role::Grid);
    let with_home = !w.one_device && rp.grid.is_empty() && seen(Role::Home);
    let (mut day_drawn, mut day_returned) = (vec![0.0; n], vec![0.0; n]);
    // The sun's, the batteries' and the home's use by day, for the months.
    let mut day_flows = vec![[0.0; 4]; n];
    // The credit for energy returned, with a grid part and an export tariff
    // in force on a day begun, and each day's.
    let mut credit: Option<f64> = None;
    let mut day_credit = vec![0.0; n];
    let (mut hour_drawn, mut hour_returned) = (vec![0.0; hn], vec![0.0; hn]);
    let mut home_figures = None;
    let with_home_days = with_grid || with_home;
    // The grid's low-carbon share, from the hours' energy drawn and the
    // closed days' sums.
    let mut low: Vec<days::LowDay> = Vec::new();
    if with_grid || with_home {
        let balance = rp.all();
        let hours: std::collections::BTreeSet<i64> = balance
            .iter()
            .flat_map(|&k| ins[k].keys().chain(outs[k].keys()).copied())
            .collect();
        (day_measured, day_estimated, day_cost) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        (hour_measured, hour_estimated) = (vec![0.0; hn], vec![0.0; hn]);
        let mut netted = false;
        if with_grid
            && w.export
                .as_ref()
                .is_some_and(|x| x.kind(&x.local_days(&w.days)).is_some())
        {
            credit = Some(0.0);
        }
        let mut drawn_by_hour: Vec<(i64, f64)> = Vec::new();
        // The home's use, its meter's, the cost, drawn, returned and the
        // credit of each hour of the rows and each closed day, summed in
        // time order a month at a time.
        let mut each: Vec<(i64, [f64; 6])> = Vec::new();
        for h in hours {
            let f = balance_hour(w, &rp, &nesting, h, &ins, &outs, with_grid);
            netted |= f.netted;
            // The public grid's energy alone (in a flat, the building's sun
            // aside).
            let c = prices.cost(f.by, h, f.public);
            if with_grid {
                drawn_by_hour.push((h, f.public));
            }
            // Returned energy at the hour's export price, a negative price a
            // negative credit.
            let credited = match credit {
                Some(_) if f.returned > 0.0 => f.returned / 1000.0 * export_price(w, h).unwrap_or(0.0),
                _ => 0.0,
            };
            each.push((h, [f.used, f.meter, c, f.drawn, f.returned, credited]));
            if let Some(j) = hour_at(h) {
                hour_measured[j] += f.used;
                hour_drawn[j] += f.drawn;
                hour_returned[j] += f.returned;
            }
            if let Some(j) = day_of(h) {
                day_measured[j] += f.used;
                day_cost[j] += c;
                day_drawn[j] += f.drawn;
                day_returned[j] += f.returned;
                day_credit[j] += credited;
                for (x, y) in day_flows[j]
                    .iter_mut()
                    .zip([f.produced, f.charged, f.discharged, f.used])
                {
                    *x += y;
                }
            }
        }
        if with_grid {
            low.extend(w.quarters.low_carbon_sums(&drawn_by_hour));
        }
        if let Some(t) = trace.as_deref_mut() {
            t.home = Some(each.iter().map(|(h, x)| (*h, x[0], x[2])).collect());
        }
        // The closed days' home figures, from their documents; their
        // low-carbon sums a month at a time, each kind and source once, in
        // the order last met.
        let mut month_low: Option<(i64, Vec<days::LowDay>)> = None;
        let end_low = |low: &mut Vec<days::LowDay>, m: &mut Option<(i64, Vec<days::LowDay>)>| {
            if let Some((_, l)) = m.take() {
                low.extend(l);
            }
        };
        for i in 0..n {
            let Some(d) = sum.day(i) else { continue };
            let x = &d.home;
            netted |= x.netted;
            let credited = if credit.is_some() { x.credit } else { 0.0 };
            each.push((
                w.days[i],
                [x.used, x.meter, x.cost, x.drawn, x.returned, credited],
            ));
            day_measured[i] += x.used;
            day_cost[i] += x.cost;
            day_drawn[i] += x.drawn;
            day_returned[i] += x.returned;
            for (a, b) in day_flows[i]
                .iter_mut()
                .zip([x.produced, x.charged, x.discharged, x.used])
            {
                *a += b;
            }
            if credit.is_some() {
                day_credit[i] += x.credit;
            }
            if with_grid {
                let m = sum.month_of(i);
                if month_low.as_ref().is_some_and(|(at, _)| *at != m) {
                    end_low(&mut low, &mut month_low);
                }
                let list = &mut month_low.get_or_insert_with(|| (m, Vec::new())).1;
                for l in sum.low_of(d) {
                    let mut y = match list.iter().position(|y| y.kind == l.kind && y.source == l.source) {
                        Some(k) => list.remove(k),
                        None => days::LowDay {
                            kind: l.kind.clone(),
                            source: l.source.clone(),
                            ..days::LowDay::default()
                        },
                    };
                    y.covered_wh += l.covered_wh;
                    y.low_wh += l.low_wh;
                    y.missing += l.missing;
                    list.push(y);
                }
            }
        }
        end_low(&mut low, &mut month_low);
        each.sort_by_key(|x| x.0);
        let mut by = days::ByMonth::<6>::default();
        for (t, x) in each {
            by.add(month_at(t), x);
        }
        let [home_wh, meter_wh, cost, drawn_wh, returned_wh, credited] = by.sum();
        if let Some(total) = credit.as_mut() {
            *total = credited;
        }
        measured = home_wh;
        estimated = 0.0;
        energy_cost = cost;
        let mut home = json!({ "wh": round(home_wh, 1) });
        if let Some(&k) = rp
            .homes
            .iter()
            .find(|&&k| w.parts[k].0.visible && !nesting.inside(k, end))
        {
            let c = &w.parts[k].0;
            let net = rp.homes.iter().any(|&k| w.parts[k].0.net);
            home["meter"] =
                json!({ "device": c.device, "part": c.part, "wh": round(meter_wh, 1), "net": net });
            if with_grid {
                home["disagree_wh"] = json!(round(home_wh - meter_wh, 1));
            }
        }
        // A source missing: a part waits for its question, or energy went
        // out to the grid with no solar or battery part to give it.
        let missing = w.waiting || (returned_wh > 0.0 && rp.solar.is_empty() && rp.battery.is_empty());
        let (r, why) = roles::rest(home_wh, top_measured, top_estimated, missing);
        let mut rest = json!({ "wh": round(r, 1) });
        if let Some(why) = why.filter(|_| round(r, 1) < 0.0) {
            rest["reason"] = json!(why.as_str());
        }
        let mut gridj = with_grid.then(|| {
            json!({
                "drawn_wh": round(drawn_wh, 1),
                "returned_wh": round(returned_wh, 1),
                "parts": rp.grid
                    .iter()
                    .filter(|&&k| w.parts[k].0.visible && !nesting.inside(k, end))
                    .take(MAX_PARTS)
                    .map(|&k| {
                        let c = &w.parts[k].0;
                        json!({ "device": c.device, "part": c.part, "net": c.net })
                    })
                    .collect::<Vec<_>>(),
                "netted": netted,
            })
        });
        if let Some(g) = gridj.as_mut()
            && let Some(l) = low_carbon::pick(&low)
        {
            g["low_carbon"] = l;
        }
        // With the balance pricing the parts' energy: the rest's at what the
        // home paid, its sun and its cost at the grid's price.
        let paid = worked.as_ref().and_then(balance::Worked::home);
        if let Some((sun, _, _)) = paid
            && r > 0.0
        {
            rest["sun_share"] = json!(round(((sun - top_sun) / r).clamp(0.0, 1.0), 3));
        }
        if pricing.is_some() {
            rest["cost"] = json!(round(energy_cost - top_cost, 4));
            if let Some((_, cost, at_grid)) = paid {
                rest["cost"] = json!(round(cost - top_cost, 4));
                rest["cost_at_grid_price"] = json!(round(at_grid - top_at_grid, 4));
            }
            if let Some(g) = gridj.as_mut() {
                g["cost"] = json!(round(cost, 4));
            }
        }
        if let (Some(g), Some(c)) = (gridj.as_mut(), credit) {
            g["credit"] = json!(round(c, 4));
        }
        home_figures = Some((gridj, home, rest));
    }
    // Each part listed: its cost, energy, answer, part, and its energy and
    // cost at the top.
    type Listed<'a> = (f64, f64, Json, &'a Counted, (f64, f64));
    let mut parts: Vec<Listed> = Vec::new();
    for (x, &(k, i)) in listed.iter().enumerate() {
        let (c, f) = (&w.parts[k].0, &figs[x]);
        // A parent is listed at 0 Wh too, with its rest.
        if f.wh <= 0.0 && f.out <= 0.0 && levels[i].rest.is_none() {
            continue;
        }
        let estimate = nodes[i].estimated;
        let mut v = json!({
            "device": c.device,
            "part": c.part,
            "wh": round(f.wh, 1),
            "estimated": estimate,
        });
        // Asked for one device, a part with no role says why in its place.
        match c.source {
            Some(why) => v["source"] = json!(why),
            None => v["role"] = json!(c.role.as_str()),
        }
        if pricing.is_some() {
            v["cost"] = json!(round(f.cost, 4));
        }
        // With the balance pricing it: its share from the sun, and its cost
        // at the grid's import price.
        if worked.as_ref().and_then(balance::Worked::home).is_some() {
            if f.wh > 0.0 {
                v["sun_share"] = json!(round((f.sun / f.wh).clamp(0.0, 1.0), 3));
            }
            if pricing.is_some() {
                v["cost_at_grid_price"] = json!(round(f.at_grid, 4));
            }
        }
        if let How::Estimate {
            watts,
            by_level,
            off_watts,
        } = c.how
        {
            v["watts"] = json!(watts);
            v["by_level"] = json!(by_level);
            if off_watts > 0.0 {
                v["off_watts"] = json!(off_watts);
            }
        }
        if let How::Constant { watts } = c.how {
            v["watts"] = json!(watts);
            v["constant"] = json!(true);
        }
        if let Some((d, p)) = &c.counts {
            v["counts"] = json!({ "device": d, "part": p });
        }
        if let Some(up) = &levels[i].under {
            v["parent"] = up.json();
        }
        if let Some((r, why)) = levels[i].rest {
            v["rest_wh"] = json!(round(r, 1));
            if let Some(why) = why.filter(|_| round(r, 1) < 0.0) {
                v["rest_reason"] = json!(why.as_str());
            }
        }
        if c.net {
            v["net"] = json!(true);
        }
        if f.out > 0.0 {
            v["exported_wh"] = json!(round(f.out, 1));
        }
        parts.push((f.cost, f.wh, v, c, tops[x]));
    }
    parts.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)));
    // The rooms (energy/rooms.rs), of the parts listed at the top.
    let rooms = w.rooms.as_ref().filter(|s| s.rooms).map(|s| {
        rooms::group(
            s,
            parts
                .iter()
                .filter(|p| p.4.0 > 0.0 || p.4.1 != 0.0)
                .map(|p| (p.3, p.4.0, p.4.1)),
            w.pricing.is_some(),
        )
    });
    // A part in a room given to someone else is in every total, not named
    // (but for one device).
    let named = |c: &Counted| w.one_device || w.rooms.as_ref().is_none_or(|s| s.named(&c.device));
    let hidden = parts.iter().filter(|p| !named(p.3)).count();
    let with_flows = home_figures.as_ref().is_some_and(|f| f.0.is_some());
    let days: Vec<Json> = (0..n)
        .filter(|_| months.is_none() && !w.lean)
        .map(|i| {
            let mut d = json!({
                "start": format_rfc3339(w.days[i]),
                "measured_wh": round(day_measured[i], 1),
                "estimated_wh": round(day_estimated[i], 1),
            });
            if pricing.is_some() {
                d["cost"] = json!(round(day_cost[i], 4));
            }
            if with_flows {
                d["drawn_wh"] = json!(round(day_drawn[i], 1));
                d["returned_wh"] = json!(round(day_returned[i], 1));
            }
            if credit.is_some() {
                d["credit"] = json!(round(day_credit[i], 4));
            }
            d
        })
        .collect();
    let mut v = json!({
        "from": format_rfc3339(w.from),
        "to": format_rfc3339(w.to),
        "as_of": format_rfc3339(w.now.min(w.to)),
        "measured_wh": round(measured, 1),
        "estimated_wh": round(estimated, 1),
        "days": days,
        "parts": parts.into_iter().filter(|p| named(p.3)).take(MAX_PARTS).map(|p| p.2).collect::<Vec<_>>(),
        "hidden_parts": hidden,
        "unmetered": w.unmetered,
    });
    if let Some(r) = rooms {
        v["rooms"] = r;
    }
    let local = pricing.map(|p| p.local_days(&w.days)).unwrap_or_default();
    if let Some(list) = months {
        // Each month by its parts' months, or by the home's figures.
        let figures = match with_home_days || !sum.by_months() {
            true => [day_measured.as_slice(), &day_estimated, &day_cost],
            false => [placed[0].as_slice(), &placed[1], &placed[2]],
        };
        let flows = with_flows.then_some([day_drawn.as_slice(), &day_returned]);
        v["months"] = by_month(w, list, &local, figures, flows);
    }
    if !hour_starts.is_empty() && !w.lean {
        v["hours"] = hour_starts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let mut x = json!({
                    "start": format_rfc3339(*h),
                    "measured_wh": round(hour_measured[i], 1),
                    "estimated_wh": round(hour_estimated[i], 1),
                });
                if with_flows {
                    x["drawn_wh"] = json!(round(hour_drawn[i], 1));
                    x["returned_wh"] = json!(round(hour_returned[i], 1));
                }
                x
            })
            .collect();
    }
    let balance = home_figures.is_some();
    if let Some((g, home, rest)) = home_figures {
        if let Some(g) = g {
            v["grid"] = g;
        }
        v["home"] = home;
        v["rest"] = rest;
    }
    if w.lean {
        if let Some(pr) = pricing {
            v["currency"] = json!(pr.currency);
            v["energy_cost"] = json!(round(energy_cost, 4));
        } else if let Some(x) = &w.export
            && credit.is_some()
        {
            v["currency"] = json!(x.currency);
        }
        if let Some(t) = trace {
            t.currency = v["currency"].as_str().map(str::to_owned);
        }
        return v;
    }
    balance::fill(
        w,
        (&ins, &outs),
        (&sum, worked.as_ref()),
        &rp,
        &nesting,
        &hour_starts,
        &mut v,
    );
    if !w.one_device && !w.unassigned.is_empty() {
        v["unassigned"] = json!(w.unassigned);
    }
    // How many hours of the period have each flag, over the parts the
    // figures come from: with the home's figures the parts of its balance,
    // otherwise the parts listed; a closed day's from its document. With
    // them, the hours priced at a fallback, with no price and by their
    // quarter hours of the closed days.
    let from_flags: Vec<usize> = if balance {
        rp.all()
    } else {
        listed.iter().map(|x| x.0).collect()
    };
    let mut flagged: BTreeMap<String, std::collections::BTreeSet<i64>> = BTreeMap::new();
    let mut closed_hours = [0usize; 3];
    for &k in &from_flags {
        let Some(f) = w.flags.get(k) else { continue };
        for (hour, bits) in f.range(w.from..w.to) {
            // A balance part's hours inside a part of its own role are that
            // part's; a closed day's are its document's.
            if (balance && nesting.inside(k, *hour)) || held(*hour) {
                continue;
            }
            for word in history::flag_words(*bits) {
                flagged.entry(word.to_owned()).or_default().insert(*hour);
            }
        }
    }
    for i in 0..n {
        let Some(d) = sum.day(i) else { continue };
        // Each day it holds: a month's each, a day itself.
        for (o, &day) in w.days[i..].iter().take(d.len()).enumerate() {
            let (mut counted, mut quarters) = (0u32, 0u32);
            let mut by_word: BTreeMap<&str, u32> = BTreeMap::new();
            for &k in &from_flags {
                if balance && nesting.inside(k, day) {
                    continue;
                }
                let (h, q) = d.masks(o, k);
                counted |= h;
                quarters |= q;
                for (word, m) in d.flags_on(o, k) {
                    *by_word.entry(word).or_default() |= m;
                }
            }
            for (word, m) in by_word {
                let e = flagged.entry(word.to_owned()).or_default();
                // A closed day's hours, apart from the rows' by their place.
                for bit in 0..32 {
                    if m & (1 << bit) != 0 {
                        e.insert(day - day.rem_euclid(HOUR) + i64::from(bit) * HOUR);
                    }
                }
            }
            let (fallback, unpriced) = d.priced_on(o);
            closed_hours[0] += (counted & fallback).count_ones() as usize;
            closed_hours[1] += (counted & unpriced).count_ones() as usize;
            closed_hours[2] += quarters.count_ones() as usize;
        }
    }
    if !flagged.is_empty() {
        v["flags"] = flagged
            .into_iter()
            .map(|(k, hours)| (k, json!(hours.len())))
            .collect::<serde_json::Map<String, Json>>()
            .into();
    }
    if let Some(pr) = pricing {
        v["currency"] = json!(pr.currency);
        if let Some(k) = pr.kind(&local) {
            v["price"] = json!(k);
        }
        if let Some(d) = pr.price_device(&local) {
            v["price_device"] = json!(d);
        }
        if let Some(r) = &pr.refused {
            v["price_refused"] = r.clone();
        }
        if pr.has_device(&local) {
            v["fixed_price_hours"] = json!(prices.fixed.len() + closed_hours[0]);
        }
        let unpriced = prices.unpriced.len() + closed_hours[1];
        if unpriced > 0 {
            v["unpriced_hours"] = json!(unpriced);
        }
        let by_quarters = prices.by_quarters.len() + closed_hours[2];
        if by_quarters > 0 {
            v["quarter_priced_hours"] = json!(by_quarters);
        }
        v["energy_cost"] = json!(round(energy_cost, 4));
    }
    // The net total: the energy's cost and the standing charges, the
    // export tariff's with the import's, less the credit for energy
    // returned.
    if pricing.is_some() || credit.is_some() {
        let electricity: Vec<&tariffs::Pricing> = pricing.into_iter().chain(w.export.as_ref()).collect();
        let mut cost = if pricing.is_some() { energy_cost } else { 0.0 };
        if !w.one_device
            && let Some((fixed, charged)) = standing_of(&electricity, &w.days)
        {
            v["fixed_cost"] = json!(round(fixed, 4));
            v["days_charged"] = json!(charged);
            cost += fixed;
        }
        cost -= credit.unwrap_or(0.0);
        v["cost"] = json!(round(cost, 4));
        if v.get("currency").is_none()
            && let Some(x) = &w.export
        {
            v["currency"] = json!(x.currency);
        }
    }
    // The capacity fee (capacity.rs), in the net total: an electricity
    // tariff has it, so the currency is there.
    if let Some(c) = &w.capacity {
        v["capacity"] = c.json();
        v["cost"] = json!(round(v["cost"].as_f64().unwrap_or(0.0) + c.fee(), 4));
    }
    // Gas and water, each medium's cost and standing charges in the net
    // total as shown (energy/media.rs).
    if let Some((media, cost)) = media::answer(w, months) {
        v["media"] = media;
        if let Some((c, currency)) = cost {
            v["cost"] = json!(round(v["cost"].as_f64().unwrap_or(0.0) + c, 4));
            if v.get("currency").is_none() {
                v["currency"] = json!(currency);
            }
        }
    }
    if let Some(list) = months {
        months_carry(w, list, &mut v, (&day_credit, credit.is_some()), &day_flows);
    }
    v
}

/// Each month of `v["months"]` (`list`) given what its days carry (review
/// A.1): `credit`, the sun's, the batteries' and the home's figures where
/// the answer has them, and in `fixed_cost` every medium's standing charges,
/// the export tariff's with the import's (also with no import tariff); so
/// the months, with their media's, add up to the period's net total.
fn months_carry(
    w: &Work,
    list: &[(i64, i64)],
    v: &mut Json,
    (day_credit, with_credit): (&[f64], bool),
    day_flows: &[[f64; 4]],
) {
    let has = |k: &str| v.get(k).is_some();
    let (solar, battery, home) = (has("solar"), has("battery"), v["home"].get("wh").is_some());
    let electricity: Vec<&tariffs::Pricing> = w.pricing.iter().chain(w.export.as_ref()).collect();
    let media_months: Vec<Vec<Json>> = ["gas", "water", "heat"]
        .iter()
        .filter_map(|m| {
            v["media"]
                .get(*m)
                .and_then(|x| x.get("months"))
                .and_then(Json::as_array)
                .cloned()
        })
        .collect();
    let Some(out) = v.get_mut("months").and_then(Json::as_array_mut) else {
        return;
    };
    for (j, (m, &(a, b))) in out.iter_mut().zip(list).enumerate() {
        let days: Vec<usize> = (0..w.days.len())
            .filter(|&i| (a..b).contains(&w.days[i]))
            .collect();
        let sum = |k: usize| days.iter().map(|&i| day_flows[i][k]).sum::<f64>();
        if with_credit {
            m["credit"] = json!(round(days.iter().map(|&i| day_credit[i]).sum::<f64>(), 4));
        }
        if solar {
            m["produced_wh"] = json!(round(sum(0), 1));
        }
        if battery {
            m["charged_wh"] = json!(round(sum(1), 1));
            m["discharged_wh"] = json!(round(sum(2), 1));
        }
        if home {
            m["home_wh"] = json!(round(sum(3), 1));
        }
        if w.one_device {
            continue;
        }
        let begun: Vec<i64> = days.iter().map(|&i| w.days[i]).collect();
        let own = standing_of(&electricity, &begun).map(|(f, _)| f);
        let media: Vec<f64> = media_months
            .iter()
            .filter_map(|ms| ms.get(j).and_then(|x| x["fixed_cost"].as_f64()))
            .collect();
        if own.is_some() || !media.is_empty() {
            m["fixed_cost"] = json!(round(own.unwrap_or(0.0) + media.iter().sum::<f64>(), 4));
        }
    }
}

/// `months`: each month of `list` (the period's, cut to it) with its days'
/// energy measured and estimated and cost (`figures`, by day of `w.days`,
/// whose local days are `local` when there is a price), and the standing
/// charges of its days as `fixed_cost` counts them; with the home's grid
/// figures (`flows`, drawn and returned by day), what was drawn and
/// returned, as the days have it.
fn by_month(
    w: &Work,
    list: &[(i64, i64)],
    local: &[i64],
    figures: [&[f64]; 3],
    flows: Option<[&[f64]; 2]>,
) -> Json {
    let mut sums = vec![[0.0; 3]; list.len()];
    let mut grid = vec![[0.0; 2]; list.len()];
    let mut days_of_month: Vec<Vec<i64>> = vec![Vec::new(); list.len()];
    for (i, start) in w.days.iter().enumerate() {
        // The month whose end is after the day's midnight.
        let j = list.partition_point(|(_, end)| end <= start);
        if j == list.len() {
            continue;
        }
        for (sum, by_day) in sums[j].iter_mut().zip(figures) {
            *sum += by_day[i];
        }
        if let Some(f) = flows {
            for (sum, by_day) in grid[j].iter_mut().zip(f) {
                *sum += by_day[i];
            }
        }
        days_of_month[j].extend(local.get(i));
    }
    let pricing = w.pricing.as_ref();
    list.iter()
        .zip(sums.iter().zip(&days_of_month))
        .zip(&grid)
        .map(
            |(((start, end), ([measured, estimated, cost], days)), [drawn, returned])| {
                let mut m = json!({
                    "start": format_rfc3339(*start),
                    "end": format_rfc3339(*end),
                    "measured_wh": round(*measured, 1),
                    "estimated_wh": round(*estimated, 1),
                });
                if flows.is_some() {
                    m["drawn_wh"] = json!(round(*drawn, 1));
                    m["returned_wh"] = json!(round(*returned, 1));
                }
                if let Some(pr) = pricing {
                    m["cost"] = json!(round(*cost, 4));
                    if let Some((fixed, _)) = pr.standing(days).filter(|_| !w.one_device) {
                        m["fixed_cost"] = json!(round(fixed, 4));
                    }
                }
                if let Some(fee) = w.capacity.as_ref().and_then(|c| c.fee_of_month(*start)) {
                    m["capacity_fee"] = json!(round(fee, 4));
                }
                m
            },
        )
        .collect()
}

/// The hourly figures of a value whose rows a newer row replaces: an
/// energy meter's sums, a price's means. `pick` takes the figure.
fn replaced(
    stored: Option<&Vec<StatRow>>,
    newer: impl IntoIterator<Item = StatRow>,
    pick: impl Fn(&StatRow) -> Option<f64>,
) -> BTreeMap<i64, f64> {
    let mut out = BTreeMap::new();
    for r in stored.into_iter().flatten().copied().chain(newer) {
        if let Some(x) = pick(&r) {
            out.insert(r.start, x);
        }
    }
    out
}

/// A part's hours on: what is not written yet adds to the stored rows of
/// the same hours.
fn added(stored: Option<&Vec<StatRow>>, newer: Vec<StatRow>) -> Hours {
    let mut out = Hours::new();
    for r in stored.into_iter().flatten().copied().chain(newer) {
        let Some(s) = r.sum.filter(|s| *s > 0.0) else {
            continue;
        };
        let e = out.entry(r.start).or_insert((0.0, None));
        e.1 = match (e.1, r.mean) {
            (Some(a), Some(b)) => Some((a * e.0 + b * s) / (e.0 + s)),
            (a, b) => a.or(b),
        };
        e.0 += s;
    }
    out
}

/// What the history held of the values a question reads, not written yet,
/// read on the database thread with the stored rows, so that a batch being
/// written is in one of them, never in neither or both.
#[derive(Debug, Default)]
struct Newer {
    /// By value: its hours that ended and are not written yet, in the order
    /// they ended, then the one that runs.
    hours: HashMap<i64, Vec<StatRow>>,
    /// By value: its 5-minute periods not written yet, the same way.
    fives: HashMap<i64, Vec<StatRow>>,
    /// By value: its time on's hours not written yet, the one that runs
    /// counted up to now.
    on: HashMap<i64, Vec<StatRow>>,
}

impl Newer {
    /// What the history holds of these values' hours, of these values' 5
    /// minutes and of these values' time on, at `now`.
    fn of(h: &History, hours: impl IntoIterator<Item = i64>, fives: &[i64], on: &[i64], now: i64) -> Newer {
        let unwritten = |v: i64, hour: bool| {
            let u = h.unwritten(v, hour);
            (v, u.ended.into_iter().chain(u.running).collect())
        };
        Newer {
            hours: hours.into_iter().map(|v| unwritten(v, true)).collect(),
            fives: fives.iter().map(|v| unwritten(*v, false)).collect(),
            on: on.iter().map(|v| (*v, h.on_time_rows(*v, now))).collect(),
        }
    }

    fn hours(&self, value: i64) -> &[StatRow] {
        self.hours.get(&value).map_or(&[], Vec::as_slice)
    }

    fn fives(&self, value: i64) -> &[StatRow] {
        self.fives.get(&value).map_or(&[], Vec::as_slice)
    }

    fn on(&self, value: i64) -> Vec<StatRow> {
        self.on.get(&value).cloned().unwrap_or_default()
    }
}

/// The flags of a meter's hours from `from` to `to`, into it and out of it,
/// a newer row's in place of a stored one's, and the hour a meter was
/// replaced in; none for an estimate.
fn flags_of(
    h: &Newer,
    c: &Counted,
    stored: &HashMap<i64, Vec<StatRow>>,
    from: i64,
    to: i64,
) -> BTreeMap<i64, u32> {
    let mut out = BTreeMap::new();
    if c.how != How::Meter {
        return out;
    }
    for v in c.value.into_iter().chain(c.out) {
        let mut of: BTreeMap<i64, u32> = BTreeMap::new();
        let newer = h.hours(v).iter().copied();
        for r in stored.get(&v).into_iter().flatten().copied().chain(newer) {
            if r.start < from || r.start >= to {
                continue;
            }
            of.insert(r.start, r.flags);
        }
        for (k, f) in of {
            if f != 0 {
                *out.entry(k).or_insert(0) |= f;
            }
        }
    }
    if let Some(t) = c.replaced_at.filter(|t| (from..to).contains(t)) {
        *out.entry(t).or_insert(0) |= history::flag::REPLACED;
    }
    out
}

/// A value's hours, from what `stats.db` holds and what is not written
/// yet: a meter's sums, or an estimate's hours on.
fn rows_of(
    h: &Newer,
    v: Option<i64>,
    how: How,
    stored: &HashMap<i64, Vec<StatRow>>,
    from: i64,
    to: i64,
) -> Hours {
    let Some(v) = v else { return Hours::new() };
    let mut hours = match how {
        How::Meter => replaced(stored.get(&v), h.hours(v).iter().copied(), |r| r.sum)
            .into_iter()
            .map(|(k, x)| (k, (x, None)))
            .collect(),
        How::Estimate { .. } => added(stored.get(&v), h.on(v)),
        How::Constant { .. } => Hours::new(),
    };
    hours.retain(|k, _| *k >= from && *k < to);
    hours
}

/// A grid part's 5-minute energy into it and out of it, by the start of
/// each 5 minutes.
fn steps_of(
    h: &Newer,
    c: &Counted,
    five: &HashMap<i64, Vec<StatRow>>,
    from: i64,
    to: i64,
) -> BTreeMap<i64, (f64, f64)> {
    let mut out: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    for (k, v) in [(0, c.value), (1, c.out)] {
        let Some(v) = v else { continue };
        for (t, x) in replaced(five.get(&v), h.fives(v).iter().copied(), |r| r.sum).range(from..to) {
            let e = out.entry(*t).or_insert((0.0, 0.0));
            if k == 0 {
                e.0 = x.max(0.0);
            } else {
                e.1 = x.max(0.0);
            }
        }
    }
    out
}

/// The start of the value `?3`'s first hourly row in the days `?1` to
/// `?2` that `stat_hour` holds: the days walked up, stopping at the first
/// row.
pub(crate) fn first_hour_sql() -> String {
    format!(
        "SELECT start FROM stat_hour WHERE d IN {} AND value_id = ?3 ORDER BY d, start LIMIT 1",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// Where a total's oldest hourly rows can be, as `stat_run` keeps it
/// (`h_first`, never after the oldest): one seek.
pub(crate) const FIRST_HOUR_FROM_SQL: &str = "SELECT h_first FROM stat_run WHERE value_id = ?1";

/// The start of a value's first hourly row in `stats.db`, if it has one:
/// the day where `stat_run` says its oldest rows can be, which holds the
/// first, one seek; were that day empty, the days walked up from it; from
/// the table's first day for a value it says nothing of.
pub(crate) fn first_stored_hour(stats: &rusqlite::Connection, value: i64) -> Result<Option<i64>, String> {
    use rusqlite::OptionalExtension;
    let e = |e: rusqlite::Error| e.to_string();
    let walk = |lo: i64, hi: i64| {
        stats
            .prepare_cached(&first_hour_sql())
            .and_then(|mut st| {
                st.query_row(rusqlite::params![lo, hi, value], |r| r.get(0))
                    .optional()
            })
            .map_err(e)
    };
    let from: Option<i64> = stats
        .prepare_cached(FIRST_HOUR_FROM_SQL)
        .and_then(|mut st| st.query_row([value], |r| r.get(0)).optional())
        .map_err(e)?
        .flatten();
    match from.map(|h| h / crate::db::HOUR_BUCKET) {
        Some(day) => match walk(day, day)? {
            Some(first) => Ok(Some(first)),
            None => walk(day.saturating_add(1), i64::MAX),
        },
        None => walk(i64::MIN, i64::MAX),
    }
}

/// The first hour of a meter's value: of its rows stored (`stored`, the
/// first of them), ended and not written yet, and running.
fn first_hour_of(h: &Newer, value: i64, stored: Option<i64>) -> Option<i64> {
    stored
        .into_iter()
        .chain(h.hours(value).iter().map(|r| r.start))
        .min()
}

/// One period of an answer: its bounds, the instant its figures run to
/// (now, or the cut of a compared period), the cut, and the midnights of
/// its days begun by then.
struct Span {
    from: i64,
    to: i64,
    now: i64,
    cut: Option<i64>,
    days: Vec<i64>,
}

/// The hour a compared period is cut in counts by its share before the
/// cut (5 minutes of 60 at 14:05): an hourly row is all a past hour has.
fn cut_hour(hours: &mut Hours, cut: i64) {
    if let Some(x) = hours.get_mut(&(cut - cut.rem_euclid(HOUR))) {
        x.0 *= cut.rem_euclid(HOUR) as f64 / HOUR as f64;
    }
}

/// One period's counted parts with their hours into them, and of each its
/// hours out of it, a grid part's 5-minute steps and its hours' flags.
struct PeriodParts {
    parts: Vec<(Counted, Hours)>,
    outs: Vec<Hours>,
    steps: Vec<BTreeMap<i64, (f64, f64)>>,
    flags: Vec<BTreeMap<i64, u32>>,
}

/// Each counted part's hours of one period, into it and out of it, a grid
/// part's 5-minute steps and their flags, from the rows read. A helper on a
/// part with a meter of its own counts up to the meter's first hour: by
/// the hour asked, never by what the meter says now, so a meter that starts
/// to report later takes nothing from the hours before it. A meter
/// replaced counts the hours before the swap's, the one that replaced it
/// that hour on. A period cut before its end has its hours up to the cut,
/// the hour it falls in by its share before it.
fn parts_of(
    h: &Newer,
    counted: &[Counted],
    stored: &HashMap<i64, Vec<StatRow>>,
    five: &HashMap<i64, Vec<StatRow>>,
    firsts: &HashMap<i64, i64>,
    s: &Span,
) -> PeriodParts {
    let span = |c: &Counted| {
        let end = c
            .until_meter
            .and_then(|v| first_hour_of(h, v, firsts.get(&v).copied()))
            .map_or(s.to, |first| first.clamp(s.from, s.to));
        let until = c.until_hour.map_or(end, |t| t.clamp(s.from, end));
        (
            c.from_hour.map_or(s.from, |t| t.clamp(s.from, s.to)),
            s.cut.map_or(until, |cut| until.min(cut)),
        )
    };
    // A cut at the period's end leaves it whole: in a time zone of half
    // hours its last hour, which starts in it, is its own.
    let cut = |mut hours: Hours| {
        if let Some(cut) = s.cut.filter(|cut| *cut < s.to) {
            cut_hour(&mut hours, cut);
        }
        hours
    };
    let mut p = PeriodParts {
        parts: Vec::with_capacity(counted.len()),
        outs: Vec::with_capacity(counted.len()),
        steps: Vec::with_capacity(counted.len()),
        flags: Vec::with_capacity(counted.len()),
    };
    for c in counted {
        let (a, b) = span(c);
        p.flags.push(flags_of(h, c, stored, a, b));
        p.outs.push(cut(rows_of(h, c.out, How::Meter, stored, a, b)));
        p.steps.push(if c.role == Role::Grid && !five.is_empty() {
            steps_of(h, c, five, a, b)
        } else {
            BTreeMap::new()
        });
        p.parts
            .push((c.clone(), cut(rows_of(h, c.value, c.how, stored, a, b))));
    }
    p
}

/// [`parts_of`] of one span whose rows are not read again: each value's
/// rows let go of once the last part counted by it has its hours, so that
/// a month of every part never holds its rows and their hours whole at
/// once (the day rollup's and the export's month, days.rs, export.rs).
fn parts_taken(
    h: &Newer,
    counted: &[Counted],
    mut stored: HashMap<i64, Vec<StatRow>>,
    five: &HashMap<i64, Vec<StatRow>>,
    firsts: &HashMap<i64, i64>,
    s: &Span,
) -> PeriodParts {
    let mut uses: HashMap<i64, usize> = HashMap::new();
    for v in counted.iter().flat_map(|c| c.value.into_iter().chain(c.out)) {
        *uses.entry(v).or_default() += 1;
    }
    let mut out = PeriodParts {
        parts: Vec::with_capacity(counted.len()),
        outs: Vec::with_capacity(counted.len()),
        steps: Vec::with_capacity(counted.len()),
        flags: Vec::with_capacity(counted.len()),
    };
    for c in counted {
        let mut mine: HashMap<i64, Vec<StatRow>> = HashMap::new();
        for v in c.value.into_iter().chain(c.out) {
            let n = uses.entry(v).or_default();
            *n = n.saturating_sub(1);
            let rows = if *n == 0 {
                stored.remove(&v)
            } else {
                stored.get(&v).cloned()
            };
            if let Some(r) = rows {
                mine.insert(v, r);
            }
        }
        let mut p = parts_of(h, std::slice::from_ref(c), &mine, five, firsts, s);
        out.parts.append(&mut p.parts);
        out.outs.append(&mut p.outs);
        out.steps.append(&mut p.steps);
        out.flags.append(&mut p.flags);
    }
    out
}

/// The local days of a period's days begun, with the day before the
/// first, for an hour of a home whose day begins on a half hour.
fn local_days(pr: &tariffs::Pricing, days: &[i64]) -> Vec<i64> {
    let mut local = pr.local_days(days);
    if let Some(first) = local.first().copied() {
        local.insert(0, first - 1);
    }
    local
}

/// The first device named by the device tariffs in force on a day of the
/// period (`days`, its days begun; not the day before, whose prices a home
/// whose day begins on a half hour reads) that was refused for the
/// currency of its prices (`refusals`, by device).
fn refused_of(pr: &tariffs::Pricing, days: &[i64], refusals: &[(String, Json)]) -> Option<Json> {
    pr.devices_named(&pr.local_days(days))
        .iter()
        .find_map(|d| refusals.iter().find(|(x, _)| x == d).map(|(_, r)| r.clone()))
}

async fn energy(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<EnergyQuery>) -> R {
    ok(figures(&core, &p, &q, now_ms()).await?)
}

/// The answer of `GET /energy` that `p` is given for `q` now, for the
/// core's own use too (energy/usual.rs): [`figures`] at the clock.
pub(crate) async fn use_of(core: &Arc<Core>, p: &Principal, q: EnergyQuery) -> Result<Json, ApiError> {
    figures(core, p, &q, now_ms()).await
}

/// What a home's energy is worked out from, taken from the model at once:
/// its time zone and tariffs, the parts counted (every part of the home by
/// its role, each saying whether the person may see it), those that could
/// be given an estimate, the installation's price devices, the grid's share
/// devices, and its gas and water parts.
#[derive(Clone)]
struct Setup {
    home: String,
    tz: TimeZone,
    tariffs: Option<Arc<tariffs::Tariffs>>,
    found: Found,
    mix: Vec<low_carbon::Source>,
    media: Vec<media::Part>,
}

impl Setup {
    /// For `p`'s answer; with `device`, of that device alone (no shares).
    fn of(m: &Model, p: &Principal, device: Option<&str>) -> Setup {
        Setup {
            home: p.home.clone(),
            tz: m.tz_of(&p.home).clone(),
            tariffs: m.tariffs.of(&p.home).map(|t| t.0),
            found: gather(m, p, device),
            mix: match device {
                None => low_carbon::sources(m),
                Some(_) => Vec::new(),
            },
            media: media::gather(m, &p.home, &|d| p.device_right(m, d) >= Right::See, device),
        }
    }

    /// Every part of `home`, whoever may see it: the day rollup's.
    fn home(m: &Model, home: &str) -> Setup {
        Setup {
            home: home.to_owned(),
            tz: m.tz_of(home).clone(),
            tariffs: m.tariffs.of(home).map(|t| t.0),
            found: gather_in(m, home, &|_| true, None),
            mix: low_carbon::sources(m),
            media: media::gather(m, home, &|_| true, None),
        }
    }

    /// The home's electricity billing day, the 1st (the calendar month)
    /// when none is set.
    fn billing_day(&self) -> u32 {
        self.tariffs
            .as_deref()
            .and_then(|t| t.media.get(tariffs::ELECTRICITY))
            .and_then(|m| m.billing_day)
            .unwrap_or(1)
    }

    fn counted(&self) -> &[Counted] {
        &self.found.counted
    }

    /// The values of the parts counted, into them.
    fn values(&self) -> Vec<i64> {
        self.found.counted.iter().filter_map(|c| c.value).collect()
    }

    /// The values the hourly rows are read of: into the parts and out of
    /// them.
    fn rows(&self) -> Vec<i64> {
        self.found
            .counted
            .iter()
            .flat_map(|c| c.value.into_iter().chain(c.out))
            .collect()
    }

    /// The values of the parts whose time on is counted.
    fn on(&self) -> Vec<i64> {
        self.found
            .counted
            .iter()
            .filter(|c| c.how.estimated())
            .filter_map(|c| c.value)
            .collect()
    }

    /// Several grid parts are netted by 5-minute step where those rows are
    /// kept (energy/roles.rs): their values, in and out; none for one
    /// device or a single grid part.
    fn grid_fives(&self, one_device: bool) -> Vec<i64> {
        let grid: Vec<&Counted> = self
            .found
            .counted
            .iter()
            .filter(|c| c.role == Role::Grid)
            .collect();
        if one_device || grid.len() < 2 {
            return Vec::new();
        }
        grid.iter()
            .flat_map(|c| c.value.into_iter().chain(c.out))
            .collect()
    }
}

/// What the home's tariffs price by over some periods: its electricity
/// tariffs (none without any, and no cost then), its export tariffs (the
/// credit for energy returned), gas's and water's (for a home with a part
/// of the medium), the price devices the device tariffs in force name, in
/// the home's currency, and those refused for another currency, whose
/// hours take the fallback.
struct Prices {
    pricing: Option<tariffs::Pricing>,
    export: Option<tariffs::Pricing>,
    gas: Option<tariffs::Pricing>,
    water: Option<tariffs::Pricing>,
    heat: Option<tariffs::Pricing>,
    sources: Vec<PriceDevice>,
    refusals: Vec<(String, Json)>,
}

/// [`Prices`] for the periods whose days begun are `each` (their midnights):
/// what the tariffs in force on those days need, the day before each
/// period's first too, for an hour of a home whose day begins on a half
/// hour; the public holidays of the home's area around them.
fn prices_for(core: &Core, s: &Setup, each: &[&[i64]]) -> Prices {
    let t = s.tariffs.as_deref();
    let of_medium = |m: media::Medium| {
        t.filter(|_| s.media.iter().any(|x| x.medium == m))
            .and_then(|t| tariffs::Pricing::of(t, m.as_str(), s.tz.clone()))
    };
    let mut p = Prices {
        pricing: t.and_then(|t| tariffs::Pricing::new(t, s.tz.clone())),
        export: t.and_then(|t| tariffs::Pricing::of(t, tariffs::EXPORT, s.tz.clone())),
        gas: of_medium(media::Medium::Gas),
        water: of_medium(media::Medium::Water),
        heat: of_medium(media::Medium::Heat),
        sources: Vec::new(),
        refusals: Vec::new(),
    };
    let devices = &s.found.prices;
    for (k, pr) in [
        p.pricing.as_mut(),
        p.export.as_mut(),
        p.gas.as_mut(),
        p.water.as_mut(),
    ]
    .into_iter()
    .enumerate()
    {
        let Some(pr) = pr else { continue };
        let each: Vec<Vec<i64>> = each.iter().map(|days| local_days(pr, days)).collect();
        let local = each.concat();
        for id in pr.devices_named(&local) {
            match devices.iter().find(|d| d.device == id) {
                Some(d) if d.currency.eq_ignore_ascii_case(&pr.currency) => {
                    if !p.sources.iter().any(|x| x.device == d.device) {
                        p.sources.push(d.clone());
                    }
                }
                found => {
                    // The electricity tariffs' refusals are said, period by
                    // period ([`refused_of`]).
                    if let Some(d) = found
                        && k == 0
                    {
                        p.refusals.push((
                            id.clone(),
                            json!({ "device": d.device, "currency": d.currency, "home_currency": pr.currency }),
                        ));
                    }
                    pr.set_device(id, None);
                }
            }
        }
        if pr.needs_holidays(&local) {
            let mut holidays = BTreeSet::new();
            for l in &each {
                if let (Some(a), Some(b)) = (l.first(), l.last()) {
                    holidays.extend(tariffs::holidays_of(core, &s.home, &s.tz.name, a - 1, b + 1));
                }
            }
            pr.set_holidays(holidays);
        }
    }
    p
}

/// The hours to read: from `from` to before `to`, and the hours a feed may
/// have published a price ahead for up to before `until` (the period's now
/// or cut).
type Window = (i64, i64, i64);

/// What the hours of some windows are worked out from.
struct Rows {
    /// Each value's stored hourly rows, into the parts and out of them.
    stored: HashMap<i64, Vec<StatRow>>,
    /// Several grid parts' stored 5-minute rows, where kept.
    five: HashMap<i64, Vec<StatRow>>,
    /// The first stored hour of each meter a helper counts until.
    firsts: HashMap<i64, i64>,
    /// What the history held not written yet, read beside them.
    newer: Newer,
    /// The hours priced by their quarter hours, and the grid's low-carbon
    /// shares (quarters.rs).
    quarters: quarters::Read,
}

/// The values whose rows not written yet a read of `s` takes: the parts'
/// hours in and out, their time on, the meters helpers count until, the
/// price devices' prices now and ahead, and the gas and water parts'.
fn newer_values(s: &Setup, sources: &[PriceDevice]) -> Vec<i64> {
    s.rows()
        .into_iter()
        .chain(s.found.counted.iter().filter_map(|c| c.until_meter))
        .chain(s.media.iter().flat_map(media::Part::read_values))
        .chain(
            sources
                .iter()
                .flat_map(|d| std::iter::once(d.now).chain(d.ahead.iter().map(|(_, v)| *v))),
        )
        .collect()
}

/// What the history holds not written yet of what a read of `s` takes, at
/// `now`: on the database thread, beside the stored rows, so that a batch
/// being written is in one of them, never in neither or both.
fn newer_of(history: &Mutex<History>, s: &Setup, p: &Prices, now: i64, one_device: bool) -> Newer {
    Newer::of(
        &lock(history),
        newer_values(s, &p.sources),
        &s.grid_fives(one_device),
        &s.on(),
        now,
    )
}

/// Reads on `stats` every row `windows` are worked out from, `newer` being
/// what the history held not written yet beside them, and puts each price
/// device's hourly prices into `p`'s tariffs: the parts' hours in and out,
/// several grid parts' 5-minute rows where kept, the first hour of each
/// meter a helper counts until, each price device's prices
/// ([`hourly_prices`]), and the 5-minute rows of the hours priced by their
/// quarter hours and of the low-carbon share.
/// `(now, one_device, apart)`: the instant read at, one device's answer,
/// and the home's grid parts counted apart (`phases_apart`: no netting).
fn read_rows(
    stats: &rusqlite::Connection,
    history: &Arc<Mutex<History>>,
    newer: Newer,
    s: &Setup,
    p: &mut Prices,
    windows: &[Window],
    (now, one_device, apart): (i64, bool, bool),
) -> Result<Rows, String> {
    let values = s.rows();
    let mut stored: HashMap<i64, Vec<StatRow>> = HashMap::new();
    for (from, to, _) in windows {
        for (v, rows) in history::read_hours_on(stats, &values, *from, to - 1, history::MAX_POINTS)? {
            stored.entry(v).or_default().extend(rows);
        }
    }
    let mut five: HashMap<i64, Vec<StatRow>> = HashMap::new();
    if !apart {
        let kept = history::five_min_kept_from(now);
        for (from, to, _) in windows {
            let from = kept.max(*from);
            if from >= *to {
                continue;
            }
            for v in s.grid_fives(one_device) {
                let rows = days::fives(stats, v, from, *to)?;
                five.entry(v)
                    .or_default()
                    .extend(rows.into_iter().map(|(start, x)| StatRow {
                        value_id: v,
                        start,
                        sum: Some(x),
                        ..StatRow::default()
                    }));
            }
        }
    }
    // The first hour each meter a helper counts until counted itself: its
    // own, kept apart from history brought in (brought.rs).
    let mut firsts = HashMap::new();
    for v in s.found.counted.iter().filter_map(|c| c.until_meter) {
        if let Some(first) = brought::first_counted(stats, v)? {
            firsts.insert(v, first);
        }
    }
    for d in p.sources.clone() {
        let hourly = hourly_prices(stats, &newer, &d, windows)?;
        for pr in [
            p.pricing.as_mut(),
            p.export.as_mut(),
            p.gas.as_mut(),
            p.water.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            pr.set_device(d.device.clone(), Some(hourly.clone()));
        }
    }
    let periods: Vec<(i64, i64)> = windows.iter().map(|(a, b, _)| (*a, *b)).collect();
    let ask = quarters::Ask::new(
        p.pricing.as_ref(),
        &p.sources,
        &s.found.counted,
        s.mix.clone(),
        &periods,
        now,
    );
    let quarters = quarters::read(stats, history, &ask)?;
    Ok(Rows {
        stored,
        five,
        firsts,
        newer,
        quarters,
    })
}

/// A price device's prices, hour by hour, over `windows`: each hour's mean
/// and last price now, else what it published ahead.
fn hourly_prices(
    stats: &rusqlite::Connection,
    newer: &Newer,
    d: &PriceDevice,
    windows: &[Window],
) -> Result<Hourly, String> {
    let mut rows: Vec<PriceRow> = Vec::new();
    for (from, to, _) in windows {
        let first = from - AHEAD * HOUR;
        if !d.feed {
            rows.extend(newest_before(stats, d.now, first)?);
        }
        let read = history::read_hours_on(stats, &[d.now], first, to - 1, history::MAX_POINTS)?;
        rows.extend(read.into_values().flatten().map(|r| (r.start, r.mean, r.last)));
    }
    let mut now_prices: BTreeMap<i64, (Option<f64>, Option<f64>)> = BTreeMap::new();
    let not_written = newer.hours(d.now).iter().map(|r| (r.start, r.mean, r.last));
    for (start, mean, last) in rows.into_iter().chain(not_written) {
        now_prices.insert(start, (mean, last));
    }
    let mut ahead_newer = Vec::new();
    for (k, v) in &d.ahead {
        for r in newer.hours(*v) {
            if let Some(x) = r.mean {
                ahead_newer.push((*k, r.start, x));
            }
        }
    }
    let mut by: BTreeMap<i64, f64> = now_prices
        .iter()
        .filter_map(|(h, (mean, _))| mean.map(|x| (*h, x)))
        .collect();
    let mut need = Vec::new();
    for (from, _, until) in windows {
        need.extend(unpriced(&by, *from, *until, d.feed));
    }
    need.sort_unstable();
    need.dedup();
    if !need.is_empty() {
        let rows = ahead_rows(stats, &d.ahead, &runs_of(&need))?;
        by.extend(published_ahead(&need, rows.into_iter().chain(ahead_newer)));
    }
    let carried = (!d.feed).then(|| {
        now_prices
            .iter()
            .filter_map(|(h, (_, last))| last.map(|x| (*h, x)))
            .collect()
    });
    Ok(Hourly { by, carried })
}

/// The windows of hourly rows of the days of `s` (a span of an answer)
/// that `sum` does not hold: runs of days that follow each other, each
/// within the span and up to the end of the hour its figures run to (no
/// row is after it, and a read makes room for the rows of every day it
/// asks for), with the instant its prices run to.
fn windows_of(s: &Span, sum: &days::Sum) -> Vec<Window> {
    let mut out: Vec<Window> = Vec::new();
    let end = s.to.min(s.now - s.now.rem_euclid(HOUR) + HOUR);
    for (i, start) in s.days.iter().enumerate() {
        if sum.holds(i) {
            continue;
        }
        let from = s.from.max(*start);
        let to = s.days.get(i + 1).map_or(end, |next| (*next).min(end));
        if from >= to {
            continue;
        }
        match out.last_mut() {
            Some(w) if w.1 == from => w.1 = to,
            _ => out.push((from, to, 0)),
        }
    }
    for w in &mut out {
        w.2 = w.1.min(s.now + 1);
    }
    out
}

/// What a period's balance is read for (energy/balance.rs, `read`): the
/// period, the spans of its hours worked out from the rows, and the instant
/// its figures run to.
type BalanceAsk = ((i64, i64), Vec<(i64, i64)>, i64);

/// Windows put together where they overlap or touch, each hour read once.
fn merged(mut list: Vec<Window>) -> Vec<Window> {
    list.sort_unstable();
    let mut out: Vec<Window> = Vec::new();
    for w in list {
        match out.last_mut() {
            Some(x) if w.0 <= x.1 => {
                x.1 = x.1.max(w.1);
                x.2 = x.2.max(w.2);
            }
            _ => out.push(w),
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// How many answers of `GET /energy` this thread worked out, a span of
    /// [`span_figures`] one each: what a digest costs
    /// (energy/digest_tests.rs).
    pub(crate) static ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `GET /energy`'s answer for `p` at `now`, priced by the home's tariffs
/// (tariffs.rs): the one pricing, which goals and budgets read as theirs
/// (budget.rs). The period asked and, with `compare`, the one compared
/// with it, each worked out alike: a closed day from its document (days.rs)
/// in a period of more than [`MAX_HOURS`] hours, the other days from one
/// read of both periods' hourly rows; gas and water from their own rows.
pub(crate) async fn figures(
    core: &Arc<Core>,
    p: &Principal,
    q: &EnergyQuery,
    now: i64,
) -> Result<Json, ApiError> {
    #[cfg(test)]
    ASKED.with(|n| n.set(n.get() + 1));
    if let Some(d) = &q.device {
        visible_device(core, p, d, Right::See)?;
    }
    let group = q
        .group
        .as_deref()
        .map_or(Some(periods::Group::Day), periods::Group::parse)
        .ok_or_else(|| ApiError::invalid("/group", "day or month"))?;
    let compare = q
        .compare
        .as_deref()
        .map(|c| {
            periods::Compare::parse(c).ok_or_else(|| ApiError::invalid("/compare", "previous or last_year"))
        })
        .transpose()?;
    let include = included(q.include.as_deref())?;
    let (s, running, rooms) = {
        let m = lock(&core.model);
        let s = Setup::of(&m, p, q.device.as_deref());
        // Water running now (energy/running.rs).
        let running = running::water_of(&m, &s.media, now);
        // Where each part is, and whether the person sees it named.
        let rooms = rooms::Snapshot::of(&m, p, s.counted(), include.contains("rooms"));
        (s, running, rooms)
    };
    let tz = s.tz.clone();
    let asked = bounds(&tz, q, now, s.billing_day())?;
    let mine = Span {
        from: asked.from,
        to: asked.to,
        now,
        cut: None,
        days: days_of(&tz, asked.from, asked.to, now)?,
    };
    // The period compared, cut while the one asked runs; at most 400 days
    // on its own too.
    let other = match compare {
        None => None,
        Some(how) => {
            let (from, to) = periods::compared(&tz, &asked, how);
            let cut = periods::cut(&tz, &asked, how, (from, to), now);
            let until = cut.unwrap_or(now);
            let days = days_within(&tz, from, to, until, MAX_COMPARED_DAYS)
                .ok_or_else(|| ApiError::invalid("/compare", "a compared period of at most 401 days"))?;
            Some(Span {
                from,
                to,
                now: until,
                cut,
                days,
            })
        }
    };
    // The forecast of the period asked (the compared one has its own
    // figures, no forecast).
    let forecast = match include.contains("forecast") {
        true => forecast::of(core, p, &tz, (mine.from, mine.to), now).await?,
        false => None,
    };
    let one_device = q.device.is_some();
    // What the balance reads beside the parts' energy, for each period
    // (energy/balance.rs), in the answer's database call below.
    let plan = balance::plan(&lock(&core.model), p, s.counted(), one_device);
    let spans: Vec<&Span> = std::iter::once(&mine).chain(&other).collect();
    let mut sums: Vec<days::Sum> = spans
        .iter()
        .map(|sp| days::Sum::of(s.counted().iter(), sp.days.len()).with_months(&tz, &sp.days))
        .collect();
    // The capacity fee of both periods (capacity.rs): for the home's answer,
    // for someone who may see a grid part, with the grid's drawn power now
    // while the asked period holds now.
    let asks = capacity_asks(core, &s, one_device, &mine, other.as_ref(), now);
    // The closed days of a period longer than its hours, from their
    // documents, with their peaks for its capacity fee; the rest from the
    // hourly rows.
    if mine.to - mine.from > MAX_HOURS * HOUR && !one_device {
        // By month, whole months from their summaries; a part's replacement
        // within a month has it summed from its days.
        let by_month = group == periods::Group::Month;
        let swaps: Vec<i64> = s
            .counted()
            .iter()
            .filter(|c| c.replaces.is_some())
            .filter_map(|c| c.from_hour)
            .collect();
        let asks: Vec<days::Asked> = spans
            .iter()
            .enumerate()
            .map(|(i, sp)| {
                let fee = asks.get(i).is_some_and(Option::is_some);
                days::Asked::of(&tz, (sp.from, sp.to), sp.now, &sp.days, (fee, by_month, &swaps))
            })
            .collect();
        sums = days::from_documents(core, &s.home, asks, sums).await?;
    }
    let held: Vec<Option<capacity::Held>> = sums.iter_mut().map(days::Sum::take_held).collect();
    // In a building, the shares of its sun and common use
    // (energy/sharing.rs): the closed days' from their documents, the
    // others from the rows now.
    let (shares, shared_total) = if p.building && !one_device {
        let mine_sum = sums.first();
        let held: Vec<bool> = (0..mine.days.len())
            .map(|i| mine_sum.is_some_and(|x| x.holds(i)))
            .collect();
        // The closed days' from their documents, oldest first.
        let mut total = sums.first_mut().and_then(days::Sum::take_shared);
        let (c2, h2, days2, span) = (
            core.clone(),
            s.home.clone(),
            mine.days.clone(),
            (mine.from, mine.to),
        );
        let (shares, per_day) = core
            .db
            .call(move |dbs| {
                sharing::shares_on(&c2, dbs, &h2, &days2, span, now, &|i| {
                    held.get(i).copied().unwrap_or(false)
                })
            })
            .await?;
        for d in per_day.iter().flatten() {
            total.get_or_insert_default().add(d);
        }
        (shares, total)
    } else {
        (sharing::Shares::default(), None)
    };
    // Each period's hours not answered from their documents: the hourly
    // rows read, and the balance's 5-minute steps.
    let each_windows: Vec<Vec<Window>> = spans
        .iter()
        .zip(&sums)
        .map(|(sp, sum)| windows_of(sp, sum))
        .collect();
    let balance_asks: Vec<BalanceAsk> = spans
        .iter()
        .zip(&each_windows)
        .map(|(sp, ws)| ((sp.from, sp.to), ws.iter().map(|w| (w.0, w.1)).collect(), sp.now))
        .collect();
    let windows = merged(each_windows.into_iter().flatten().collect());
    let each: Vec<&[i64]> = spans.iter().map(|sp| sp.days.as_slice()).collect();
    let prices = prices_for(core, &s, &each);
    // Gas and water from their own rows of both periods whole.
    let media_windows: Vec<(i64, i64)> = spans.iter().map(|sp| (sp.from, sp.to)).collect();
    let (shared, s2, c2, tz2) = (core.history.clone(), s.clone(), core.clone(), tz.clone());
    let (rows, prices, media_rows, apart, capacities, balance_reads) = core
        .db
        .call(move |dbs| {
            let mut balance_reads = Vec::with_capacity(balance_asks.len());
            for (span, steps, until) in &balance_asks {
                balance_reads.push(balance::read(dbs, &shared, &plan, &tz2, *span, steps, *until)?);
            }
            let mut prices = prices;
            let newer = newer_of(&shared, &s2, &prices, now, one_device);
            let apart = roles_api::phases_apart(&dbs.home, &s2.home)?;
            let rows = read_rows(
                &dbs.stats,
                &shared,
                newer,
                &s2,
                &mut prices,
                &windows,
                (now, one_device, apart),
            )?;
            let media_values: Vec<i64> = s2.media.iter().flat_map(media::Part::read_values).collect();
            let mut media_rows: HashMap<i64, Vec<StatRow>> = HashMap::new();
            for (from, to) in media_windows {
                for (v, r) in
                    history::read_hours_on(&dbs.stats, &media_values, from, to - 1, history::MAX_POINTS)?
                {
                    media_rows.entry(v).or_default().extend(r);
                }
            }
            let mut capacities = Vec::with_capacity(asks.len());
            for (i, ask) in asks.iter().enumerate() {
                capacities.push(match ask {
                    Some(a) => capacity::read(&c2, dbs, a, held.get(i).and_then(Option::as_ref))?,
                    None => None,
                });
            }
            Ok((rows, prices, media_rows, apart, capacities, balance_reads))
        })
        .await?;
    let mut balance_reads = balance_reads.into_iter();
    let (mine_balance, other_balance) = (
        balance_reads.next().unwrap_or_default(),
        balance_reads.next().unwrap_or_default(),
    );
    let mut capacities = capacities.into_iter();
    let (mine_capacity, their_capacity) = (capacities.next().flatten(), capacities.next().flatten());
    let Prices {
        mut pricing,
        export,
        gas,
        water,
        heat,
        refusals,
        ..
    } = prices;
    let Found {
        counted,
        unmetered,
        unassigned,
        waiting,
        ..
    } = s.found;
    let media_parts = s.media;
    // The heavy part off the async thread: each period's parts from the
    // rows read, the rows let go of, then the answers, the compared one
    // first, as the one asked takes the pricing after. A bench counts this
    // thread's blocks as it counts the asker's (review B.9).
    let asked_to = mine.to;
    #[cfg(test)]
    let measured_here = quarters::tests::counting::on();
    let mut answer = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        quarters::tests::counting::here(measured_here);
        let Rows {
            stored,
            five,
            firsts,
            newer,
            quarters,
        } = rows;
        let mine_parts = parts_of(&newer, &counted, &stored, &five, &firsts, &mine);
        let theirs = other
            .as_ref()
            .map(|sp| parts_of(&newer, &counted, &stored, &five, &firsts, sp));
        drop((stored, five));
        let quarters = Arc::new(quarters);
        let months = |sp: &Span| {
            (group == periods::Group::Month).then(|| periods::months(&tz, sp.from, sp.to, &sp.days))
        };
        type Each = Option<tariffs::Pricing>;
        let medium = |sp: &Span, (gas, water, heat): (Each, Each, Each)| {
            let mut m = media::Media::read(media_parts.clone(), running, &newer, &media_rows, sp.from, sp.to);
            let boxed = |t: tariffs::Pricing| Box::new(t) as Box<dyn media::Priced + Send + Sync>;
            m.gas = gas.map(boxed);
            m.water = water.map(boxed);
            m.heat = heat.map(boxed);
            m
        };
        let mut sums = sums.into_iter();
        let mine_sum = sums.next().unwrap_or_else(|| days::Sum::of(counted.iter(), 0));
        let mut compared = None;
        if let (Some(sp), Some(pp), Some(sum)) = (other, theirs, sums.next()) {
            if let Some(pr) = pricing.as_mut() {
                pr.refused = refused_of(pr, &sp.days, &refusals);
            }
            let list = months(&sp);
            let w = Work {
                from: sp.from,
                to: sp.to,
                media: medium(&sp, (gas.clone(), water.clone(), heat.clone())),
                days: sp.days,
                pricing,
                export: export.clone(),
                parts: pp.parts,
                outs: pp.outs,
                steps: pp.steps,
                flags: pp.flags,
                unmetered: Vec::new(),
                unassigned: Vec::new(),
                one_device,
                rooms: Some(rooms.clone()),
                apart,
                waiting,
                now: sp.now,
                quarters: quarters.clone(),
                capacity: their_capacity,
                balance: other_balance,
                shared: sharing::Shares::default(),
                lean: false,
            };
            // Its hours whenever the asked answer has them.
            let most = if mine.to - mine.from <= MAX_HOURS * HOUR {
                MAX_COMPARED_HOURS
            } else {
                0
            };
            let mut v = answer_with(&w, sum, list.as_deref(), most);
            if let Some(cut) = sp.cut {
                v["cut"] = json!(format_rfc3339(cut));
            }
            compared = Some(v);
            pricing = w.pricing;
        }
        if let Some(pr) = pricing.as_mut() {
            pr.refused = refused_of(pr, &mine.days, &refusals);
        }
        let list = months(&mine);
        let w = Work {
            from: mine.from,
            to: mine.to,
            media: medium(&mine, (gas, water, heat)),
            days: mine.days,
            pricing,
            export,
            parts: mine_parts.parts,
            outs: mine_parts.outs,
            steps: mine_parts.steps,
            flags: mine_parts.flags,
            unmetered,
            unassigned,
            one_device,
            rooms: Some(rooms),
            apart,
            waiting,
            now,
            quarters,
            capacity: mine_capacity,
            balance: mine_balance,
            shared: shares,
            lean: false,
        };
        let mut v = answer_with(&w, mine_sum, list.as_deref(), MAX_HOURS);
        if let Some(f) = forecast {
            v["forecast"] = f;
        }
        if let Some(c) = compared {
            v["compare"] = c;
        }
        v
    })
    .await
    .map_err(|e| ApiError::internal(format!("the energy answer stopped: {e}")))?;
    // In a building, the shared solar and common use (energy/sharing.rs).
    sharing::add_to(
        core,
        p,
        &mut answer,
        shared_total.as_ref(),
        (asked_to, one_device),
    )
    .await?;
    Ok(answer)
}

/// What a usual and the headline read of `GET /energy`'s answer for a span
/// (energy/usual.rs): `measured_wh`, `estimated_wh`, `energy_cost` and
/// `currency`, and each part listed with its `wh`, `cost` and `counts`,
/// to the answer's digits.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SpanFigures {
    pub measured_wh: f64,
    pub estimated_wh: f64,
    pub energy_cost: Option<f64>,
    pub currency: Option<String>,
    pub parts: Vec<SpanPart>,
}

/// A part listed in [`SpanFigures`]: its device and part, its energy and
/// cost, and for an energy-from-power helper the part it counts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpanPart {
    pub device: String,
    pub part: String,
    pub wh: f64,
    pub cost: Option<f64>,
    pub counts: Option<(String, String)>,
}

impl SpanFigures {
    /// Of an answer of `GET /energy`.
    fn of(v: &Json) -> SpanFigures {
        let id = |x: &Json| Some((x["device"].as_str()?.to_owned(), x["part"].as_str()?.to_owned()));
        SpanFigures {
            measured_wh: v["measured_wh"].as_f64().unwrap_or(0.0),
            estimated_wh: v["estimated_wh"].as_f64().unwrap_or(0.0),
            energy_cost: v["energy_cost"].as_f64(),
            currency: v["currency"].as_str().map(str::to_owned),
            parts: v["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| {
                    let (device, part) = id(x)?;
                    Some(SpanPart {
                        device,
                        part,
                        wh: x["wh"].as_f64().unwrap_or(0.0),
                        cost: x["cost"].as_f64(),
                        counts: id(&x["counts"]),
                    })
                })
                .collect(),
        }
    }
}

/// The figures `p` is given at `now` (the clock's, as [`use_of`]) for each
/// of `spans` (whole hours, each from its start to before its end), each as
/// `GET /energy` answers that span alone ([`SpanFigures`]), with no answer
/// built in full: the model read once, and the spans read and worked out a
/// run at a time, the spans that touch (a day's hours and the hour cut) in
/// one read of their rows, so that no more than a day's rows are held. A
/// span of more than [`MAX_HOURS`] hours, a home in a building and one
/// with gas, water or heat are answered span by span in full.
pub(crate) async fn span_figures(
    core: &Arc<Core>,
    p: &Principal,
    spans: &[(i64, i64)],
    now: i64,
) -> Result<Vec<SpanFigures>, ApiError> {
    let (s, rooms, plan) = {
        let m = lock(&core.model);
        let s = Setup::of(&m, p, None);
        let rooms = rooms::Snapshot::of(&m, p, s.counted(), false);
        let plan = balance::plan(&m, p, s.counted(), false);
        (s, rooms, plan)
    };
    if p.building || !s.media.is_empty() || spans.iter().any(|(a, b)| b - a > MAX_HOURS * HOUR) {
        let mut out = Vec::with_capacity(spans.len());
        for &(from, to) in spans {
            let q = EnergyQuery {
                from: Some(format_rfc3339(from)),
                to: Some(format_rfc3339(to)),
                ..EnergyQuery::default()
            };
            out.push(SpanFigures::of(&figures(core, p, &q, now).await?));
        }
        return Ok(out);
    }
    // Each span an answer worked out, as `figures` counts its own.
    #[cfg(test)]
    ASKED.with(|n| n.set(n.get() + spans.len()));
    // The runs of spans that touch, in the order asked within each run.
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| spans[i]);
    let mut runs: Vec<(i64, Vec<usize>)> = Vec::new();
    for i in order {
        match runs.last_mut() {
            Some((end, run)) if spans[i].0 <= *end => {
                *end = (*end).max(spans[i].1);
                run.push(i);
            }
            _ => runs.push((spans[i].1, vec![i])),
        }
    }
    let mut out: Vec<Option<SpanFigures>> = vec![None; spans.len()];
    let shared = Arc::new((s, rooms, plan));
    for (_, run) in runs {
        let figures = run_figures(core, &shared, run.iter().map(|&i| spans[i]).collect(), now, false).await?;
        for (i, (f, _)) in run.into_iter().zip(figures) {
            out[i] = Some(f);
        }
    }
    Ok(out.into_iter().map(Option::unwrap_or_default).collect())
}

/// What `p`'s figures of closed days rest on, for the usual's days kept in
/// memory (energy/usual_days.rs): a hash of everything a span's figures
/// take from the model (the parts counted and how, whom they are shown and
/// named to, the tariffs and the price devices, the balance's plan, the
/// time zone, the holidays the tariffs may price by), and the values whose
/// rows they read. None for a home whose figures are answered in full (a
/// building's, or with gas, water or heat).
pub(crate) fn usual_basis(core: &Core, p: &Principal, days: (i64, i64)) -> Option<(u64, Vec<i64>)> {
    use std::hash::{Hash, Hasher};
    let (s, rooms, plan) = {
        let m = lock(&core.model);
        let s = Setup::of(&m, p, None);
        let rooms = rooms::Snapshot::of(&m, p, s.counted(), false);
        let plan = balance::plan(&m, p, s.counted(), false);
        (s, rooms, plan)
    };
    if p.building || !s.media.is_empty() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!(
        "{:?} {:?} {:?} {:?} {:?}",
        s.found.counted, s.found.prices, s.tariffs, s.tz, plan
    )
    .hash(&mut h);
    rooms.unnamed_sorted().hash(&mut h);
    if s.tariffs.is_some() {
        tariffs::holidays_of(core, &s.home, &s.tz.name, days.0 - 1, days.1 + 1).hash(&mut h);
    }
    let mut values = newer_values(&s, &s.found.prices);
    values.extend(plan.values());
    values.sort_unstable();
    values.dedup();
    Some((h.finish(), values))
}

/// What each hour of each of the closed local days `spans` (each a day's
/// first hour to the next day's) adds to `p`'s figures of a span within it
/// at `now` (energy/usual_days.rs): each day worked out as `GET /energy`
/// answers it alone, as [`span_figures`] works it out. None for a home
/// whose figures are answered in full ([`usual_basis`]).
pub(crate) async fn day_hours(
    core: &Arc<Core>,
    p: &Principal,
    spans: &[(i64, i64)],
    now: i64,
) -> Result<Option<Vec<usual_days::DayHours>>, ApiError> {
    let (s, rooms, plan) = {
        let m = lock(&core.model);
        let s = Setup::of(&m, p, None);
        let rooms = rooms::Snapshot::of(&m, p, s.counted(), false);
        let plan = balance::plan(&m, p, s.counted(), false);
        (s, rooms, plan)
    };
    if p.building || !s.media.is_empty() || spans.iter().any(|(a, b)| b - a > MAX_HOURS * HOUR) {
        return Ok(None);
    }
    let shared = Arc::new((s, rooms, plan));
    let mut out = Vec::with_capacity(spans.len());
    for &span in spans {
        for (_, hours) in run_figures(core, &shared, vec![span], now, true).await? {
            out.push(hours.unwrap_or_default());
        }
    }
    Ok(Some(out))
}

/// [`span_figures`] of one run of spans that touch: one database call for
/// their rows and balance, then each span worked out as `answer_with` does
/// in its lean mode, off the async thread; with `trace`, what each of its
/// hours adds ([`day_hours`]).
async fn run_figures(
    core: &Arc<Core>,
    shared: &Arc<(Setup, rooms::Snapshot, balance::Plan)>,
    spans: Vec<(i64, i64)>,
    now: i64,
    trace: bool,
) -> Result<Vec<(SpanFigures, Option<usual_days::DayHours>)>, ApiError> {
    let s = &shared.0;
    let tz = s.tz.clone();
    let list: Vec<Span> = spans
        .iter()
        .map(|&(from, to)| {
            Ok(Span {
                from,
                to,
                now,
                cut: None,
                days: days_of(&tz, from, to, now)?,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    let sums: Vec<days::Sum> = list
        .iter()
        .map(|sp| days::Sum::of(s.counted().iter(), sp.days.len()))
        .collect();
    let each_windows: Vec<Vec<Window>> = list
        .iter()
        .zip(&sums)
        .map(|(sp, sum)| windows_of(sp, sum))
        .collect();
    let balance_asks: Vec<BalanceAsk> = list
        .iter()
        .zip(&each_windows)
        .map(|(sp, ws)| ((sp.from, sp.to), ws.iter().map(|w| (w.0, w.1)).collect(), sp.now))
        .collect();
    let windows = merged(each_windows.into_iter().flatten().collect());
    let each: Vec<&[i64]> = list.iter().map(|sp| sp.days.as_slice()).collect();
    let prices = prices_for(core, s, &each);
    let (history, inside) = (core.history.clone(), shared.clone());
    let (rows, prices, apart, balance_reads) = core
        .db
        .call(move |dbs| {
            let (s, _, plan) = &*inside;
            let mut balance_reads = Vec::with_capacity(balance_asks.len());
            for (span, steps, until) in &balance_asks {
                balance_reads.push(balance::read(dbs, &history, plan, &s.tz, *span, steps, *until)?);
            }
            let mut prices = prices;
            let newer = newer_of(&history, s, &prices, now, false);
            let apart = roles_api::phases_apart(&dbs.home, &s.home)?;
            let rows = read_rows(
                &dbs.stats,
                &history,
                newer,
                s,
                &mut prices,
                &windows,
                (now, false, apart),
            )?;
            Ok((rows, prices, apart, balance_reads))
        })
        .await?;
    let Prices {
        mut pricing,
        export,
        refusals,
        ..
    } = prices;
    let shared = shared.clone();
    #[cfg(test)]
    let measured_here = quarters::tests::counting::on();
    tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        quarters::tests::counting::here(measured_here);
        let (s, rooms, _) = &*shared;
        let Rows {
            stored,
            five,
            firsts,
            newer,
            quarters,
        } = rows;
        let quarters = Arc::new(quarters);
        let mut out = Vec::with_capacity(list.len());
        for ((sp, sum), balance) in list.into_iter().zip(sums).zip(balance_reads) {
            let pp = parts_of(&newer, s.counted(), &stored, &five, &firsts, &sp);
            if let Some(pr) = pricing.as_mut() {
                pr.refused = refused_of(pr, &sp.days, &refusals);
            }
            let w = Work {
                from: sp.from,
                to: sp.to,
                days: sp.days,
                pricing,
                export: export.clone(),
                parts: pp.parts,
                outs: pp.outs,
                steps: pp.steps,
                flags: pp.flags,
                rooms: Some(rooms.clone()),
                apart,
                waiting: s.found.waiting,
                now,
                quarters: quarters.clone(),
                balance,
                lean: true,
                ..Work::default()
            };
            let mut hours = trace.then(usual_days::DayHours::default);
            let v = answer_traced(&w, sum, None, MAX_HOURS, hours.as_mut());
            out.push((SpanFigures::of(&v), hours));
            pricing = w.pricing;
        }
        out
    })
    .await
    .map_err(|e| ApiError::internal(format!("the energy figures stopped: {e}")))
}

/// What the capacity fee of the asked period and the compared one is read
/// for ([`capacity::read`]), in that order: none for one device, for
/// someone who may see no grid part, or a home without electricity
/// tariffs; the asked period's projection with the grid's drawn power now
/// (the live topic's, [`capacity::drawn_now`]) while it holds now.
fn capacity_asks(
    core: &Arc<Core>,
    s: &Setup,
    one_device: bool,
    mine: &Span,
    other: Option<&Span>,
    now: i64,
) -> Vec<Option<capacity::Ask>> {
    let sees_grid = s.counted().iter().any(|c| c.role == Role::Grid && c.visible);
    let Some(t) = s.tariffs.clone().filter(|_| !one_device && sees_grid) else {
        return Vec::new();
    };
    let has_fee = t
        .of(tariffs::ELECTRICITY)
        .iter()
        .any(|x| x.capacity_fee.is_some());
    if !has_fee {
        return Vec::new();
    }
    let holds_now = mine.from <= now && now < mine.to;
    let power = holds_now.then(|| {
        let snap = live::snapshot(core, &s.home);
        capacity::Power {
            at: now,
            grid_w: snap.grid.map(|g| g.w),
            phases_w: snap.phases.iter().map(|p| p.w).collect(),
        }
    });
    let ask = |sp: &Span, now: Option<capacity::Power>| capacity::Ask {
        home: s.home.clone(),
        tz: s.tz.clone(),
        tariffs: t.clone(),
        days: sp.days.iter().map(|d| s.tz.local_day(*d)).collect(),
        until: sp.now,
        now,
    };
    std::iter::once(Some(ask(mine, power)))
        .chain(other.map(|sp| Some(ask(sp, None))))
        .collect()
}

/// Each counted part's hours of the days `from` to before `to` of a home,
/// read on the database thread, with what they are priced by: the work a
/// day rollup makes its documents from (days.rs), as `GET /energy` makes
/// its days.
/// `apart`: the home's grid parts counted apart (`phases_apart`).
fn work_of(
    core: &Core,
    stats: &rusqlite::Connection,
    s: &Setup,
    days: Vec<i64>,
    (from, to): (i64, i64),
    (now, apart): (i64, bool),
) -> Result<Work, String> {
    let mut prices = prices_for(core, s, &[&days]);
    let newer = newer_of(&core.history, s, &prices, now, false);
    let windows = [(from, to, to.min(now + 1))];
    let rows = read_rows(
        stats,
        &core.history,
        newer,
        s,
        &mut prices,
        &windows,
        (now, false, apart),
    )?;
    let span = Span {
        from,
        to,
        now,
        cut: None,
        days,
    };
    let pp = parts_taken(
        &rows.newer,
        s.counted(),
        rows.stored,
        &rows.five,
        &rows.firsts,
        &span,
    );
    Ok(Work {
        from,
        to,
        days: span.days,
        pricing: prices.pricing,
        export: prices.export,
        parts: pp.parts,
        outs: pp.outs,
        steps: pp.steps,
        flags: pp.flags,
        unmetered: Vec::new(),
        unassigned: Vec::new(),
        one_device: false,
        rooms: None,
        apart,
        waiting: s.found.waiting,
        now,
        media: media::Media::default(),
        quarters: Arc::new(rows.quarters),
        capacity: None,
        balance: balance::Read::default(),
        shared: sharing::Shares::default(),
        lean: false,
    })
}

/// An hour's price now: its start, mean and last price.
type PriceRow = (i64, Option<f64>, Option<f64>);

/// The value `?3`'s newest hourly row that starts before `?4`, in the
/// days `?1` to `?2` that `stat_hour` holds: the days walked down,
/// stopping at the first row.
pub(crate) fn newest_before_sql() -> String {
    format!(
        "SELECT start, mean, last FROM stat_hour WHERE d IN {} AND value_id = ?3 AND start < ?4
         ORDER BY d DESC, start DESC LIMIT 1",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// The newest hourly row of a value before `t`.
fn newest_before(stats: &rusqlite::Connection, value: i64, t: i64) -> Result<Option<PriceRow>, String> {
    let mut st = stats
        .prepare_cached(&newest_before_sql())
        .map_err(|e| e.to_string())?;
    // The days the table holds walked down from `t`'s, stopping at the first row.
    let mut rows = st
        .query_map(
            rusqlite::params![i64::MIN, t / crate::db::HOUR_BUCKET, value, t],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    rows.next().transpose().map_err(|e| e.to_string())
}

/// The whole hours of a feed's period that began by `until` and have no
/// price now, and for which it may have published one ahead: it gave a
/// price now in one of the [`AHEAD`] hours before. None for a source that
/// reports its price when it changes (its price holds instead).
fn unpriced(by: &BTreeMap<i64, f64>, from: i64, until: i64, feed: bool) -> Vec<i64> {
    if !feed {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut hour = first_hour(from);
    while hour < until {
        if !by.contains_key(&hour) && by.range(hour - AHEAD * HOUR..hour).next().is_some() {
            out.push(hour);
        }
        hour += HOUR;
    }
    out
}

/// Hours in order as runs of hours that follow each other: `(first, last)`.
fn runs_of(hours: &[i64]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for &h in hours {
        match out.last_mut() {
            Some(run) if run.1 + HOUR == h => run.1 = h,
            _ => out.push((h, h)),
        }
    }
    out
}

/// The hourly rows of the values in the JSON list `?5` that start from `?3`
/// to `?4`, in the days `?1` to `?2` that `stat_hour` holds: one seek per
/// day and value.
pub(crate) fn ahead_sql() -> String {
    format!(
        "SELECT value_id, start, mean FROM stat_hour WHERE d IN {}
           AND value_id IN (SELECT value FROM json_each(?5)) AND start >= ?3 AND start <= ?4",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// The prices published ahead for the hours of `runs`: part `hour_k`'s
/// hourly means from `k` hours before each run, `(k, start, mean)`.
fn ahead_rows(
    stats: &rusqlite::Connection,
    ahead: &[(i64, i64)],
    runs: &[(i64, i64)],
) -> Result<Vec<(i64, i64, f64)>, String> {
    let mut out = Vec::new();
    if ahead.is_empty() {
        return Ok(out);
    }
    let ids: Vec<i64> = ahead.iter().map(|(_, v)| *v).collect();
    let ids = serde_json::to_string(&ids).map_err(|e| e.to_string())?;
    let k_of: HashMap<i64, i64> = ahead.iter().map(|(k, v)| (*v, *k)).collect();
    let mut st = stats.prepare_cached(&ahead_sql()).map_err(|e| e.to_string())?;
    for (first, last) in runs {
        let (from, to) = (first - AHEAD * HOUR, last - HOUR);
        if from > to {
            continue;
        }
        let days = (from / crate::db::HOUR_BUCKET, to / crate::db::HOUR_BUCKET);
        let rows = st
            .query_map(rusqlite::params![days.0, days.1, from, to, ids], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (v, start, mean) = row.map_err(|e| e.to_string())?;
            if let (Some(k), Some(x)) = (k_of.get(&v), mean) {
                out.push((*k, start, x));
            }
        }
    }
    Ok(out)
}

/// For each hour of `need`, the price published nearest ahead of it: of
/// the rows `(k, start, mean)` of part `hour_k`, the one of the smallest
/// `k` whose hour `start` + `k` hours is that hour.
fn published_ahead(need: &[i64], rows: impl IntoIterator<Item = (i64, i64, f64)>) -> BTreeMap<i64, f64> {
    let mut best: BTreeMap<i64, (i64, f64)> = BTreeMap::new();
    for (k, start, x) in rows {
        let hour = start + k * HOUR;
        if need.binary_search(&hour).is_err() {
            continue;
        }
        match best.get(&hour) {
            Some((kk, _)) if *kk <= k => {}
            _ => {
                best.insert(hour, (k, x));
            }
        }
    }
    best.into_iter().map(|(h, (_, x))| (h, x)).collect()
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy", get(energy))
        .route("/energy/always-on", get(always_on::always_on))
        .route("/energy/headline", get(headline::headline))
        .merge(roles_api::routes())
        .merge(profile::routes())
        .merge(tariffs::routes())
        .merge(budget::routes())
        .merge(bills::routes())
        .merge(fixes::routes())
        .merge(brought::routes())
        .merge(calibrate::routes())
        .merge(plan::routes())
        .merge(digest::routes())
        .merge(power_down::routes())
        .merge(sessions::routes())
        .merge(sharing::routes())
}

pub mod bills;
pub mod brought;
pub mod capacity;
pub(crate) mod closed;
pub mod days;
mod export;
pub mod fixes;
pub mod forecast;
pub mod heat;
pub mod hunt;
pub mod import;
pub mod keep_on;
pub mod live;
pub mod low_carbon;
pub(crate) mod past;
pub mod profile;
pub mod quarters;
pub mod sessions;
pub mod sharing;
pub mod solar_check;
pub mod surplus;
pub mod switch;
#[cfg(test)]
mod switch_tests;

mod alert_words;
pub(crate) mod alerts;
#[cfg(test)]
mod alerts_tests;
pub(crate) mod device;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod export_tests;

mod always_on;
pub(crate) mod constant;
pub(crate) mod digest;
mod digest_words;
mod headline;
pub(crate) mod power_down;
mod power_down_words;
mod rooms;
pub(crate) mod usual;
pub(crate) mod usual_days;

#[cfg(test)]
mod always_on_tests;
#[cfg(test)]
mod digest_tests;
#[cfg(test)]
mod headline_tests;
#[cfg(test)]
mod power_down_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_roles;
#[cfg(test)]
mod usual_tests;
