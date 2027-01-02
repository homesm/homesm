//! Gas, water and heat (docs/contracts/api.md, "Gas and water", "Heat";
//! architecture.md, "Energy"): each a medium of its own, never added to
//! electricity or to another, in `GET /energy`'s `media`. Heat is counted as
//! gas and water are, in Wh where they count litres, from its meter's
//! `energy`; its heat pumps' electricity and COP are energy/heat.rs's.
//!
//! A medium's parts are the parts of its role (`gas`, `water`), which they
//! take by themselves. Each part's `volume` counts in each hour by the rules
//! for totals, in litres, as its hourly statistics hold it (a meter's m³ are
//! 1,000 L, converted where the reading comes in). Gas's energy, each hour
//! of each part, is its meter's own `energy` for the hour where it has one,
//! else its volume through the calorific value of the gas tariff in force on
//! the local day the hour starts in, else none. Each medium is priced by its
//! own tariffs ([`Priced`]), with its own standing charges, and its cost and
//! standing charges are in the answer's net total.
//!
//! The structure is the home's, the view is the person's: the tree of each
//! medium (a hot water meter inside the home's water meter, the roles' tree
//! of energy/roles.rs, hour by hour with its replacements) is made from every
//! part of the medium; a medium's figures are the sum of the top-level parts
//! the person may see, a part they may see shown under its nearest ancestor
//! they may see, at the top below ancestors they may not see. Gas and water
//! have no everything else: a part the person may not see is in no figure.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use homesm_base::time::format_rfc3339;
use serde_json::{Map, Value as Json, json};

use super::roles::{self, Meters, Node, PartRef, Role, Swaps, Tree};
use super::running::Water;
use super::{How, Newer, Work, has, hours_of_period, round, rows_of};
use crate::history::{self, StatRow};
use crate::model::Model;

/// Grams of CO₂ equivalent per kWh of natural gas: the UK government's
/// greenhouse gas conversion factor for natural gas (100 % mineral blend)
/// per kWh on a gross calorific value, as gas bills count kWh, 0.18442 kg
/// CO₂e ("Greenhouse gas reporting: conversion factors 2026", full set,
/// Fuels, https://www.gov.uk/government/publications/greenhouse-gas-reporting-conversion-factors-2026,
/// read on 28 November 2026; docs/contracts/api.md, "Gas and water").
pub const GAS_CO2_G_PER_KWH: f64 = 184.42;
/// A medium's parts listed, the most volume first.
pub const MAX_PARTS: usize = 500;
/// The gas and water parts of a home gathered at most, both media together.
pub const MAX_GATHERED: usize = 2 * MAX_PARTS;

/// Gas, water or heat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    Gas,
    Water,
    Heat,
}

impl Medium {
    pub const ALL: [Medium; 3] = [Medium::Gas, Medium::Water, Medium::Heat];

    /// Its name in the API (`media.gas`, `media.water`), its role's.
    pub fn as_str(self) -> &'static str {
        self.role().as_str()
    }

    pub fn role(self) -> Role {
        match self {
            Medium::Gas => Role::Gas,
            Medium::Water => Role::Water,
            Medium::Heat => Role::Heat,
        }
    }

    /// The capability of its meters.
    pub fn capability(self) -> &'static str {
        match self {
            Medium::Gas => "gas_meter",
            Medium::Water => "water_meter",
            Medium::Heat => "heat_meter",
        }
    }

    pub fn of(role: Role) -> Option<Medium> {
        match role {
            Role::Gas => Some(Medium::Gas),
            Role::Water => Some(Medium::Water),
            Role::Heat => Some(Medium::Heat),
            _ => None,
        }
    }
}

/// A medium's tariffs as `GET /energy` prices its hours and charges its
/// days by: the evaluation of the home's tariffs of that medium (T1's
/// energy/tariffs.rs, `in_force` and `standing_charges`; docs/contracts/api.md,
/// "Tariffs"). Given only while the home has a tariff of the medium, its own
/// or the installation's default.
pub trait Priced {
    /// The currency of its prices and charges (the home's, ISO 4217).
    fn currency(&self) -> &str;
    /// The price per unit of the hour that starts at `hour` (UTC ms) at the
    /// tariff in force then: a kWh of gas as metered after its calorific
    /// value, a m³ of water; none before the medium's first tariff.
    fn price(&self, hour: i64) -> Option<f64>;
    /// Gas: the calorific value (kWh per m³) of the tariff in force on the
    /// local day the hour at `hour` starts in; none when that tariff has none,
    /// whatever the tariff before it had.
    fn calorific_value(&self, hour: i64) -> Option<f64>;
    /// The standing charges of the local days that start at `midnights`
    /// (one after another), each at the tariff in force that day, and how
    /// many days had one; none while no tariff of the medium has one.
    fn standing(&self, midnights: &[i64]) -> Option<(f64, usize)>;
}

/// A medium's tariffs of the home, as T1's evaluation prices them
/// (`tariffs::Pricing::of`): its `fixed`, `time_of_use` and `device`
/// prices, the calorific value and the standing charges of the tariff in
/// force each local day.
impl Priced for super::tariffs::Pricing {
    fn currency(&self) -> &str {
        &self.currency
    }
    fn price(&self, hour: i64) -> Option<f64> {
        self.at(hour).map(|(p, _)| p)
    }
    fn calorific_value(&self, hour: i64) -> Option<f64> {
        super::tariffs::Pricing::calorific_value(self, hour)
    }
    fn standing(&self, midnights: &[i64]) -> Option<(f64, usize)> {
        super::tariffs::Pricing::standing(self, &self.local_days(midnights))
    }
}

/// A part of gas or water of the home, as `gather` finds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub at: PartRef,
    pub medium: Medium,
    /// The part above it, as set (a part of the same role).
    pub parent: Option<PartRef>,
    /// Whether the person may see it: only the parts they may see are in a
    /// figure; the others shape the tree.
    pub visible: bool,
    /// Its `volume`'s value, once it has one.
    pub volume: Option<i64>,
    /// A gas part's `energy`'s value, once it has one.
    pub energy: Option<i64>,
    /// It reports its flow (`flow` among its values).
    pub flow: bool,
    /// The part it replaced, from `from_hour` on.
    pub replaces: Option<PartRef>,
    pub from_hour: Option<i64>,
    /// Another part replaced it: it counts the hours before this one.
    pub until_hour: Option<i64>,
    /// The hour a meter was replaced in, flagged `replaced`.
    pub replaced_at: Option<i64>,
    /// A heat part paired with the electricity that made its heat: that
    /// electricity part, the heat pump's key (energy/heat.rs).
    pub pump: Option<PartRef>,
    /// That electricity: each part of its chain of replacements, its value
    /// and the hours it counts (from, until).
    pub electricity: Vec<(i64, Option<i64>, Option<i64>)>,
    /// Whether the person may see that electricity part.
    pub electricity_visible: bool,
}

impl Part {
    /// The values whose hourly rows it is counted from.
    pub fn values(&self) -> impl Iterator<Item = i64> + '_ {
        self.volume.into_iter().chain(self.energy)
    }

    /// Its values and those of a heat pump's electricity: the hourly rows
    /// read for it.
    pub fn read_values(&self) -> impl Iterator<Item = i64> + '_ {
        self.values().chain(self.electricity.iter().map(|e| e.0))
    }

    /// Whether it counts in the hour that starts at `hour`: from the hour
    /// it replaced another part in, until the hour another replaced it.
    pub fn in_force(&self, hour: i64) -> bool {
        self.from_hour.is_none_or(|f| hour >= f) && self.until_hour.is_none_or(|u| hour < u)
    }
}

/// The gas and water parts of `home` that count, every one of them, each
/// with whether the person may see it (`sees`, by device); with `device`,
/// only that device's parts, and only when they may see it. A part waiting
/// for nothing (gas and water take their role by themselves) but excluded
/// counts nowhere. At most [`MAX_GATHERED`].
pub fn gather(m: &Model, home: &str, sees: &dyn Fn(&str) -> bool, device: Option<&str>) -> Vec<Part> {
    let set = roles::SetRoles::of(m, home);
    let vid = |d: &str, part: &str, cap: &str, value: &str| {
        m.value_ids
            .get(&(d.to_owned(), part.to_owned(), cap.to_owned(), value.to_owned()))
            .copied()
    };
    let mut out = Vec::new();
    for d in m.devices.values() {
        // Never a helper, a list or another home's device.
        if d.home != home || d.module == crate::helpers::MODULE || !roles::may_count(d) {
            continue;
        }
        if device.is_some_and(|x| x != d.id) {
            continue;
        }
        let visible = sees(&d.id);
        if device.is_some() && !visible {
            continue;
        }
        for part in &d.info.parts {
            let id = part.part.as_str();
            // Only a meter of gas or water takes either role.
            if !Medium::ALL.iter().any(|x| has(d, id, x.capability())) {
                continue;
            }
            let e = roles::effective(m, d, id, &set);
            let Some(medium) = e.role.and_then(Medium::of) else {
                continue;
            };
            if e.nowhere() || !has(d, id, medium.capability()) {
                continue;
            }
            if out.len() >= MAX_GATHERED {
                return out;
            }
            let swap = roles::stored(m, &d.id, id);
            let replaces = swap.and_then(|s| s.replaces.as_ref());
            let other = replaces.filter(|s| s.device != d.id || s.part != id);
            let pump = match medium {
                Medium::Heat => super::heat::pairing(m, &d.id, id),
                _ => None,
            };
            out.push(Part {
                at: PartRef::new(&d.id, id),
                medium,
                parent: e.parent,
                visible,
                // Heat's Wh stand where gas and water count litres.
                volume: match medium {
                    Medium::Heat => vid(&d.id, id, medium.capability(), "energy"),
                    _ => vid(&d.id, id, medium.capability(), "volume"),
                },
                energy: match medium {
                    Medium::Gas => vid(&d.id, id, medium.capability(), "energy"),
                    Medium::Water | Medium::Heat => None,
                },
                flow: d
                    .part_capability(id, medium.capability())
                    .is_some_and(|c| c.values.iter().any(|v| v == "flow")),
                replaces: other.map(|s| PartRef::new(&s.device, &s.part)),
                from_hour: other.map(|s| roles::hour_of(s.at)),
                until_hour: swap.and_then(|s| s.until).map(roles::hour_of),
                replaced_at: replaces.map(|s| roles::hour_of(s.at)),
                electricity: pump
                    .as_ref()
                    .map(|r| super::heat::electricity_of(m, home, r))
                    .unwrap_or_default(),
                electricity_visible: pump.as_ref().is_some_and(|r| {
                    super::heat::chain_of(m, home, r)
                        .iter()
                        .all(|(x, _, _)| sees(&x.device))
                }),
                pump,
            });
        }
    }
    out
}

/// The replacements of a medium's parts (energy/roles.rs): each part
/// replaced, with the part that replaced it and from which hour.
pub fn swaps_of(parts: &[&Part]) -> Swaps {
    let meters = Meters::of(parts.iter().map(|p| (p.at.clone(), None)));
    Swaps::of(
        parts
            .iter()
            .map(|p| (p.at.clone(), p.replaces.as_ref(), p.from_hour, false)),
        &meters,
    )
}

/// What `GET /energy` works its gas and water out from: the parts, each
/// part's hours, water running now, and each medium's tariffs.
#[derive(Default)]
pub struct Media {
    pub parts: Vec<Part>,
    /// Each part's litres each hour, as `parts` are ordered.
    pub volume: Vec<BTreeMap<i64, f64>>,
    /// Each gas part's meter's own watt-hours each hour, as `parts` are
    /// ordered; empty for a part without them.
    pub energy: Vec<BTreeMap<i64, f64>>,
    /// The flags of each part's hours, as `parts` are ordered.
    pub flags: Vec<BTreeMap<i64, u32>>,
    /// A heat part's heat pump's electricity each hour, in Wh, as `parts`
    /// are ordered; empty for one with none.
    pub electricity: Vec<BTreeMap<i64, f64>>,
    /// The home's water now, worked out when the parts were gathered.
    pub running: Option<Water>,
    /// Each medium's tariffs; none while the home has none of the medium.
    pub gas: Option<Box<dyn Priced + Send + Sync>>,
    pub water: Option<Box<dyn Priced + Send + Sync>>,
    pub heat: Option<Box<dyn Priced + Send + Sync>>,
}

impl Media {
    /// Each part's hours from `from` to `to`, of what `stats.db` holds
    /// (`stored`) and what is not written yet, each within its span.
    pub(super) fn read(
        parts: Vec<Part>,
        running: Option<Water>,
        h: &Newer,
        stored: &HashMap<i64, Vec<StatRow>>,
        from: i64,
        to: i64,
    ) -> Media {
        let mut x = Media {
            running,
            ..Media::default()
        };
        for p in &parts {
            let a = p.from_hour.map_or(from, |t| t.clamp(from, to));
            let b = p.until_hour.map_or(to, |t| t.clamp(from, to));
            let hours = |v: Option<i64>| -> BTreeMap<i64, f64> {
                rows_of(h, v, How::Meter, stored, a, b)
                    .into_iter()
                    .map(|(k, (s, _))| (k, s.max(0.0)))
                    .collect()
            };
            x.volume.push(hours(p.volume));
            x.energy.push(hours(p.energy));
            x.flags.push(flags_of(h, p, stored, a, b));
            // The heat pump's electricity, each part of its chain within its
            // own hours.
            let mut elec: BTreeMap<i64, f64> = BTreeMap::new();
            for &(v, f, u) in &p.electricity {
                let (a, b) = (
                    f.map_or(from, |t| t.clamp(from, to)),
                    u.map_or(to, |t| t.clamp(from, to)),
                );
                for (k, (s, _)) in rows_of(h, Some(v), How::Meter, stored, a, b) {
                    *elec.entry(k).or_insert(0.0) += s.max(0.0);
                }
            }
            x.electricity.push(elec);
        }
        x.parts = parts;
        x
    }
}

/// The flags of a part's hours from `from` to `to`, a newer row's in place
/// of a stored one's, and the hour a meter was replaced in.
fn flags_of(
    h: &Newer,
    p: &Part,
    stored: &HashMap<i64, Vec<StatRow>>,
    from: i64,
    to: i64,
) -> BTreeMap<i64, u32> {
    let mut out = BTreeMap::new();
    for v in p.values() {
        let mut of: BTreeMap<i64, u32> = BTreeMap::new();
        for r in stored.get(&v).into_iter().flatten().chain(h.hours(v)) {
            if (from..to).contains(&r.start) {
                of.insert(r.start, r.flags);
            }
        }
        for (k, f) in of.into_iter().filter(|(_, f)| *f != 0) {
            *out.entry(k).or_insert(0) |= f;
        }
    }
    if let Some(t) = p.replaced_at.filter(|t| (from..to).contains(t)) {
        *out.entry(t).or_insert(0) |= history::flag::REPLACED;
    }
    out
}

// ------------------------------------------------------------------ the figures

/// How an hour's gas energy is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// No gas in the hour: nothing to know.
    NoGas,
    /// The meter's own energy.
    Meter,
    /// The volume through the calorific value.
    CalorificValue,
    /// Gas, and no energy: neither the meter's nor a calorific value.
    Without,
}

/// The energy of an hour of a gas part, in watt-hours, and how it is known:
/// its meter's own (`meter`) where it has one for the hour; else its
/// `litres` through the calorific value `cv` (kWh/m³: litres ÷ 1,000 × cv
/// kWh, so litres × cv Wh); none for an hour with gas and neither.
pub fn gas_wh(meter: Option<f64>, litres: f64, cv: Option<f64>) -> (Option<f64>, Source) {
    match (meter, cv) {
        (Some(e), _) if e > 0.0 || litres > 0.0 => (Some(e), Source::Meter),
        (Some(e), _) => (Some(e), Source::NoGas),
        (None, _) if litres <= 0.0 => (Some(0.0), Source::NoGas),
        (None, Some(c)) => (Some(litres * c), Source::CalorificValue),
        (None, None) => (None, Source::Without),
    }
}

/// A medium's figures over some hours: litres, the energy known and its
/// sources (gas), and the cost.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Tally {
    litres: f64,
    wh: f64,
    cost: f64,
    meter: bool,
    calorific: bool,
    without: bool,
}

impl Tally {
    fn add(&mut self, litres: f64, wh: Option<f64>, source: Source, cost: Option<f64>) {
        self.litres += litres;
        self.wh += wh.unwrap_or(0.0);
        self.cost += cost.unwrap_or(0.0);
        match source {
            Source::Meter => self.meter = true,
            Source::CalorificValue => self.calorific = true,
            Source::Without => self.without = true,
            Source::NoGas => {}
        }
    }

    /// The energy as given: none when the hours had gas and none of it had
    /// an energy.
    fn wh(&self) -> Option<f64> {
        (self.meter || self.calorific || !self.without).then_some(self.wh)
    }

    /// `wh_source`: none when no hour had gas.
    fn source(&self) -> Option<&'static str> {
        if self.calorific {
            Some("calorific_value")
        } else if self.meter {
            Some("meter")
        } else if self.without {
            Some("none")
        } else {
            None
        }
    }

    /// A day's or an hour's figures (`EnergyMediumStep`), its energy only
    /// `with_wh` (gas, when the period's is given).
    fn step(&self, start: i64, with_wh: bool, priced: bool) -> Json {
        let mut v = json!({ "start": format_rfc3339(start), "volume_l": round(self.litres, 1) });
        if with_wh && let Some(e) = self.wh() {
            v["wh"] = json!(round(e, 1));
        }
        if priced {
            v["cost"] = json!(round(self.cost, 4));
        }
        v
    }
}

/// One medium's answer and what of it counts in the net total.
pub(super) struct Shown {
    pub json: Json,
    /// Its cost and standing charges as shown, added; none without a tariff.
    pub cost: Option<f64>,
}

/// One medium's figures for the person, `w.media`'s parts of it, by day,
/// or with `months` (the period's local calendar months cut to it, as the
/// answer's `months` are) by month, `days` then empty; none when the home
/// has no part of it they may see (a UI shows no tab then).
pub(super) fn medium(w: &Work, medium: Medium, months: Option<&[(i64, i64)]>) -> Option<Shown> {
    let x = &w.media;
    let tariffs: Option<&(dyn Priced + Send + Sync)> = match medium {
        Medium::Gas => x.gas.as_deref(),
        Medium::Water => x.water.as_deref(),
        Medium::Heat => x.heat.as_deref(),
    };
    // The medium's parts, every one of the home's: `ks` their places in
    // `w.media`.
    let ks: Vec<usize> = (0..x.parts.len())
        .filter(|&k| x.parts[k].medium == medium)
        .collect();
    if !ks.iter().any(|&k| x.parts[k].visible) {
        return None;
    }
    let all: Vec<&Part> = ks.iter().map(|&k| &x.parts[k]).collect();
    // The tree from every part of the medium, whoever asks; the person's view
    // last (energy/roles.rs, `Tree::view`): a part they may see inside the
    // nearest part above it they may see, at the top below none.
    let swaps = swaps_of(&all);
    let empty = BTreeMap::new();
    // Each part's hours: (start, litres, the meter's own Wh); none for a
    // part the person may not see, which counts in no figure.
    let hours: Vec<Vec<(i64, f64, Option<f64>)>> = all
        .iter()
        .zip(&ks)
        .map(|(p, &k)| {
            if !p.visible {
                return Vec::new();
            }
            let (vol, en) = (&x.volume[k], x.energy.get(k).unwrap_or(&empty));
            let starts: BTreeSet<i64> = vol.keys().chain(en.keys()).copied().collect();
            starts
                .into_iter()
                .map(|h| (h, vol.get(&h).copied().unwrap_or(0.0), en.get(&h).copied()))
                .collect()
        })
        .collect();
    let nodes: Vec<Node> = all
        .iter()
        .zip(&hours)
        .map(|(p, hs)| Node {
            at: p.at.clone(),
            parent: p.parent.clone(),
            hours: hs.iter().map(|(h, l, _)| (*h, *l)).collect(),
            estimated: false,
        })
        .collect();
    let shown: Vec<bool> = all.iter().map(|p| p.visible).collect();
    // The period's last hour begun, as electricity's tree takes it.
    let end = roles::hour_of(w.to.min(w.now + 1).saturating_sub(1).max(w.from));
    let levels = Tree::of(&nodes, &swaps).view(&shown, end);
    let seen: Vec<usize> = (0..all.len()).filter(|&i| all[i].visible).collect();
    let n = w.days.len();
    let hour_starts = hours_of_period(w, super::MAX_HOURS);
    let day_of = |hour: i64| w.days.partition_point(|s| *s <= hour).checked_sub(1);
    let hour_at = |hour: i64| hour_starts.binary_search(&hour).ok();
    let (mut days, mut by_hour) = (
        vec![Tally::default(); n],
        vec![Tally::default(); hour_starts.len()],
    );
    let mut by_month = vec![Tally::default(); months.map_or(0, <[_]>::len)];
    let month_of = |hour: i64| {
        months.and_then(|ms| {
            ms.partition_point(|m| m.0 <= hour)
                .checked_sub(1)
                .filter(|&k| ms.get(k).is_some_and(|m| hour < m.1))
        })
    };
    let mut total = Tally::default();
    let (mut without, mut cost_missing) = (BTreeSet::new(), false);
    let mut flagged: BTreeMap<&'static str, BTreeSet<i64>> = BTreeMap::new();
    let mut each: Vec<Tally> = Vec::with_capacity(seen.len());
    for &i in &seen {
        let mut own = Tally::default();
        let mut top_at: BTreeMap<i64, bool> = BTreeMap::new();
        for (xi, &(h, litres, meter)) in hours[i].iter().enumerate() {
            let (wh, source) = match medium {
                Medium::Gas => gas_wh(meter, litres, tariffs.and_then(|t| t.calorific_value(h))),
                Medium::Water | Medium::Heat => (None, Source::NoGas),
            };
            let price = tariffs.and_then(|t| t.price(h));
            let cost = match medium {
                Medium::Gas => wh.map(|e| e / 1000.0 * price.unwrap_or(0.0)),
                // A m³ of water; a kWh of heat, but a heat pump's, whose cost
                // is its electricity's.
                Medium::Water => Some(litres / 1000.0 * price.unwrap_or(0.0)),
                Medium::Heat if all[i].pump.is_some() => Some(0.0),
                Medium::Heat => Some(litres / 1000.0 * price.unwrap_or(0.0)),
            };
            own.add(litres, wh, source, cost);
            let top = levels[i].top.get(xi).copied().unwrap_or(true);
            top_at.insert(h, top);
            if !top {
                continue;
            }
            total.add(litres, wh, source, cost);
            if let Some(d) = day_of(h) {
                days[d].add(litres, wh, source, cost);
            }
            if let Some(k) = hour_at(h) {
                by_hour[k].add(litres, wh, source, cost);
            }
            if let Some(k) = month_of(h) {
                by_month[k].add(litres, wh, source, cost);
            }
            if source == Source::Without {
                without.insert(h);
                cost_missing |= price.is_some();
            }
        }
        // The flags of the hours it counts at the top in.
        for (hour, bits) in &x.flags[ks[i]] {
            if top_at.get(hour).copied().unwrap_or(levels[i].under.is_none()) {
                for word in history::flag_words(*bits) {
                    flagged.entry(word).or_default().insert(*hour);
                }
            }
        }
        each.push(own);
    }
    let priced = tariffs.is_some();
    // A day's, an hour's and a part's energy as the period's is given: none
    // in a period whose gas had none, else none for one that had gas and
    // none of it had an energy.
    let with_wh = medium == Medium::Gas && total.wh().is_some();
    let mut v = json!({
        "volume_l": round(total.litres, 1),
        "days": match months {
            Some(_) => Vec::new(),
            None => days.iter().zip(&w.days).map(|(t, s)| t.step(*s, with_wh, priced)).collect::<Vec<_>>(),
        },
    });
    if !hour_starts.is_empty() {
        v["hours"] = by_hour
            .iter()
            .zip(&hour_starts)
            .map(|(t, s)| t.step(*s, with_wh, priced))
            .collect();
    }
    if medium == Medium::Gas {
        if let Some(e) = total.wh() {
            v["wh"] = json!(round(e, 1));
            v["co2_g"] = json!(round(e / 1000.0 * GAS_CO2_G_PER_KWH, 3));
        }
        if let Some(s) = total.source() {
            v["wh_source"] = json!(s);
        }
        if !without.is_empty() {
            v["hours_without_wh"] = json!(without.len());
        }
    }
    let mut counted = None;
    if let Some(t) = tariffs {
        let c = round(total.cost, 4);
        v["cost"] = json!(c);
        if cost_missing && medium == Medium::Gas {
            v["cost_missing"] = json!("calorific_value");
        }
        let fixed = (!w.one_device)
            .then(|| t.standing(&w.days))
            .flatten()
            .map(|(f, _)| round(f, 4));
        if let Some(f) = fixed {
            v["fixed_cost"] = json!(f);
        }
        counted = Some(c + fixed.unwrap_or(0.0));
    }
    // Each month with its days' figures, and the standing charges of its
    // days begun while the medium has them.
    if let Some(ms) = months {
        v["months"] = ms
            .iter()
            .zip(&by_month)
            .map(|(&(a, b), t)| {
                let mut m = t.step(a, with_wh, priced);
                m["end"] = json!(format_rfc3339(b));
                if v.get("fixed_cost").is_some() {
                    let begun: Vec<i64> = w.days.iter().copied().filter(|d| (a..b).contains(d)).collect();
                    let f = tariffs.and_then(|t| t.standing(&begun)).map_or(0.0, |x| x.0);
                    m["fixed_cost"] = json!(round(f, 4));
                }
                m
            })
            .collect();
    }
    // The parts the person may see that counted, the most volume first.
    let mut parts: Vec<(f64, Json)> = Vec::new();
    for (j, &i) in seen.iter().enumerate() {
        let own = &each[j];
        let level = &levels[i];
        if own.litres <= 0.0 && own.wh <= 0.0 && level.rest.is_none() {
            continue;
        }
        let p = all[i];
        let mut o = json!({
            "device": p.at.device,
            "part": p.at.part,
            "volume_l": round(own.litres, 1),
        });
        if with_wh && let Some(e) = own.wh() {
            o["wh"] = json!(round(e, 1));
        }
        if let Some(up) = &level.under {
            o["parent"] = up.json();
        }
        if let Some((r, why)) = level.rest {
            o["rest_l"] = json!(round(r, 1));
            if let Some(why) = why.filter(|_| round(r, 1) < 0.0) {
                o["rest_reason"] = json!(why.as_str());
            }
        }
        parts.push((own.litres, o));
    }
    parts.sort_by(|a, b| b.0.total_cmp(&a.0));
    v["parts"] = parts.into_iter().take(MAX_PARTS).map(|p| p.1).collect();
    if !flagged.is_empty() {
        v["flags"] = flagged
            .into_iter()
            .map(|(k, hours)| (k.to_owned(), json!(hours.len())))
            .collect::<Map<String, Json>>()
            .into();
    }
    // Water running now, while the period runs.
    if medium == Medium::Water
        && (w.from..w.to).contains(&w.now)
        && let Some(r) = x.running.as_ref().and_then(Water::running)
    {
        v["running"] = r;
    }
    if medium == Medium::Heat {
        in_wh(&mut v);
    }
    Some(Shown {
        json: v,
        cost: counted,
    })
}

/// Heat's answer in Wh where gas's and water's are in litres: `volume_l`
/// is `wh`, a part's `rest_l` its `rest_wh`, on the medium, its days, hours,
/// months and parts.
fn in_wh(v: &mut Json) {
    fn one(o: &mut Json) {
        if let Some(m) = o.as_object_mut() {
            for (from, to) in [("volume_l", "wh"), ("rest_l", "rest_wh")] {
                if let Some(x) = m.remove(from) {
                    m.insert(to.to_owned(), x);
                }
            }
        }
    }
    one(v);
    for k in ["days", "hours", "months", "parts"] {
        for x in v.get_mut(k).and_then(Json::as_array_mut).into_iter().flatten() {
            one(x);
        }
    }
}

/// `GET /energy`'s `media`, and what of it counts in the net total with its
/// currency; none when the home has neither medium for the person.
pub(super) fn answer(w: &Work, months: Option<&[(i64, i64)]>) -> Option<(Json, Option<(f64, String)>)> {
    let mut out = Map::new();
    let mut cost: Option<(f64, String)> = None;
    for m in Medium::ALL {
        let Some(mut s) = medium(w, m, months) else {
            continue;
        };
        if m == Medium::Heat {
            super::heat::add_cop(&mut s.json, w, months);
        }
        if let Some(c) = s.cost {
            let currency = match m {
                Medium::Gas => w.media.gas.as_deref(),
                Medium::Water => w.media.water.as_deref(),
                Medium::Heat => w.media.heat.as_deref(),
            }
            .map(|t| t.currency().to_owned())
            .unwrap_or_default();
            let e = cost.get_or_insert((0.0, currency));
            e.0 += c;
        }
        out.insert(m.as_str().to_owned(), s.json);
    }
    (!out.is_empty()).then(|| (Json::Object(out), cost))
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
