//! Heat, the heat pump and its COP (docs/contracts/api.md, "Energy",
//! "Heat"): heat is a medium of its own (energy/media.rs counts it as it
//! counts gas and water, in Wh), never added to electricity.
//!
//! A heat part is paired with the electricity that made its heat
//! ([`pairing`]): its own `made_by` (`PartEnergy.made_by`), else, for a part
//! that replaced another heat part, the pairing of the part it replaced,
//! else on a device of kind `heat_pump` that device's own part that counts
//! electricity. The heat parts paired with the same electricity part are
//! one heat pump. The pairing follows the electricity part's replacements
//! hour by hour ([`electricity_of`]): the part that replaced it counts from
//! the swap's hour, the old one the hours before.
//!
//! A day's COP is its heat pumps' heat ÷ their electricity over the heat
//! pumps with both above 0 that day; a month's and the period's the heat ÷
//! the electricity of each heat pump's days with both, added
//! (`cop_wh`, `cop_electricity_wh`). Only heat pumps whose heat and
//! electricity parts the person may both see count. Hours have no COP. The
//! heat a heat pump made is not priced by the heat tariff: its cost is its
//! electricity's.

use std::collections::BTreeMap;

use serde_json::{Value as Json, json};

use super::media::{Medium, Part};
use super::roles::{self, PartRef};
use super::{Work, meter_of, round};
use crate::model::Model;

/// The longest chain of replacements followed.
const MAX_CHAIN: usize = 16;

/// The electricity part a heat part is paired with, if any: its own
/// `made_by`; else, for a part that replaced another heat part, that one's
/// pairing; else, on a device of kind `heat_pump`, its own first part that
/// counts electricity. A helper's part is the part it counts.
pub(crate) fn pairing(m: &Model, device: &str, part: &str) -> Option<PartRef> {
    let mut at = PartRef::new(device, part);
    for _ in 0..MAX_CHAIN {
        let pe = roles::stored(m, &at.device, &at.part);
        if let Some(e) = pe.and_then(|e| e.made_by.clone()) {
            return Some(canon(m, e));
        }
        match pe.and_then(|e| e.replaces.as_ref()) {
            Some(s) if s.device != at.device || s.part != at.part => at = PartRef::new(&s.device, &s.part),
            _ => break,
        }
    }
    let d = m.devices.get(device)?;
    if d.kind != "heat_pump" {
        return None;
    }
    d.info
        .parts
        .iter()
        .map(|p| p.part.as_str())
        .find(|p| {
            *p != part && (meter_of(d, p).is_some() || helper_of(m, &PartRef::new(device, p)).is_some())
        })
        .map(|p| PartRef::new(device, p))
}

/// A part named through a helper is the part it counts.
fn canon(m: &Model, r: PartRef) -> PartRef {
    m.devices.get(&r.device).and_then(roles::counts).unwrap_or(r)
}

/// The energy-from-power helper that counts a part, if any.
fn helper_of<'a>(m: &'a Model, r: &PartRef) -> Option<&'a crate::model::DeviceRec> {
    m.devices.values().find(|d| roles::counts(d).as_ref() == Some(r))
}

/// The value an electricity part's energy into it is counted in: its own
/// meter's, else the helper's that counts it.
fn value_of(m: &Model, r: &PartRef) -> Option<i64> {
    let vid = |d: &str, p: &str, (c, v): (&str, &str)| {
        m.value_ids
            .get(&(d.to_owned(), p.to_owned(), c.to_owned(), v.to_owned()))
            .copied()
    };
    let d = m.devices.get(&r.device)?;
    if let Some(cv) = meter_of(d, &r.part) {
        return vid(&d.id, &r.part, cv);
    }
    let h = helper_of(m, r)?;
    let part = h.info.parts.first()?.part.as_str();
    vid(&h.id, part, meter_of(h, part)?)
}

/// The chain of replacements an electricity part is in, both ways, oldest
/// first: each part with the hours it counts (from, until), the old part
/// the hours before a swap's hour, the new one from it; so a pairing that
/// names the new meter covers the days before it too.
pub(crate) fn chain_of(m: &Model, home: &str, root: &PartRef) -> Vec<(PartRef, Option<i64>, Option<i64>)> {
    // Back: the parts it replaced.
    let mut back: Vec<(PartRef, i64)> = Vec::new();
    let mut at = root.clone();
    for _ in 0..MAX_CHAIN {
        match roles::stored(m, &at.device, &at.part).and_then(|e| e.replaces.as_ref()) {
            Some(s)
                if (s.device != at.device || s.part != at.part)
                    && !back.iter().any(|(r, _)| r.device == s.device && r.part == s.part) =>
            {
                back.push((PartRef::new(&s.device, &s.part), roles::hour_of(s.at)));
                at = PartRef::new(&s.device, &s.part);
            }
            _ => break,
        }
    }
    let mut out: Vec<(PartRef, Option<i64>, Option<i64>)> = Vec::new();
    // Oldest first: each counts until the swap that replaced it.
    for i in (0..back.len()).rev() {
        let from = back.get(i + 1).map(|(_, h)| *h);
        out.push((back[i].0.clone(), from, Some(back[i].1)));
    }
    // Forward: the root and the parts that replaced it.
    let mut at = root.clone();
    let mut from = back.first().map(|(_, h)| *h);
    for _ in 0..MAX_CHAIN {
        let next = m.devices.values().filter(|d| d.home == home).find_map(|d| {
            d.parts.iter().find_map(|(p, o)| {
                let s = o.energy.as_ref()?.replaces.as_ref()?;
                (s.device == at.device && s.part == at.part && (d.id != at.device || *p != at.part))
                    .then(|| (PartRef::new(&d.id, p), roles::hour_of(s.at)))
            })
        });
        out.push((at.clone(), from, next.as_ref().map(|n| n.1)));
        match next {
            Some((n, h)) if !out.iter().any(|(r, _, _)| *r == n) => {
                at = n;
                from = Some(h);
            }
            _ => break,
        }
    }
    out
}

/// The electricity of a heat pump whose heat parts are paired with `root`:
/// each part of its chain of replacements ([`chain_of`]) with the value it
/// counts in and the hours it counts.
pub(crate) fn electricity_of(m: &Model, home: &str, root: &PartRef) -> Vec<(i64, Option<i64>, Option<i64>)> {
    chain_of(m, home, root)
        .into_iter()
        .filter_map(|(r, f, u)| value_of(m, &r).map(|v| (v, f, u)))
        .collect()
}

/// A heat pump's heat by hour and its electricity by hour.
type Pump<'a> = (BTreeMap<i64, f64>, &'a BTreeMap<i64, f64>);

/// A heat pump's figures over some days: its heat and electricity.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Sums {
    heat: f64,
    electricity: f64,
}

/// Heat, electricity and the COP's heat and electricity of some days.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Cop {
    electricity: f64,
    cop_heat: f64,
    cop_electricity: f64,
}

impl Cop {
    /// A heat pump's day: its electricity counts; with both above 0, its
    /// heat and electricity count in the COP.
    fn add(&mut self, s: Sums) {
        self.electricity += s.electricity;
        if s.heat > 0.0 && s.electricity > 0.0 {
            self.cop_heat += s.heat;
            self.cop_electricity += s.electricity;
        }
    }

    fn cop(&self) -> Option<f64> {
        (self.cop_electricity > 0.0).then(|| self.cop_heat / self.cop_electricity)
    }

    /// Onto a day's step: its electricity and its COP.
    fn day(&self, v: &mut Json) {
        v["electricity_wh"] = json!(round(self.electricity, 1));
        if let Some(c) = self.cop() {
            v["cop"] = json!(round(c, 3));
        }
    }

    /// Onto a month or the period: also the COP's heat and electricity.
    fn whole(&self, v: &mut Json) {
        self.day(v);
        if self.cop().is_some() {
            v["cop_wh"] = json!(round(self.cop_heat, 1));
            v["cop_electricity_wh"] = json!(round(self.cop_electricity, 1));
        }
    }
}

/// The heat pumps' electricity and COP put onto heat's answer `v` (its
/// days, months and the period), from `w.media`'s heat parts and their
/// electricity: only the heat pumps whose heat and electricity parts the
/// person may see both. Nothing without such a heat pump.
pub(super) fn add_cop(v: &mut Json, w: &Work, months: Option<&[(i64, i64)]>) {
    let x = &w.media;
    // A heat pump counts only when the person may see all its heat parts
    // and all its electricity parts.
    let hidden: Vec<&PartRef> = x
        .parts
        .iter()
        .filter(|p| p.medium == Medium::Heat && (!p.visible || !p.electricity_visible))
        .filter_map(|p| p.pump.as_ref())
        .collect();
    // A heat part inside another heat part counts in that one.
    let heat_part = |r: &PartRef| x.parts.iter().any(|q| q.medium == Medium::Heat && q.at == *r);
    // Each heat pump: its heat by hour, and its electricity by hour.
    let mut pumps: BTreeMap<&PartRef, Pump> = BTreeMap::new();
    for (k, p) in x.parts.iter().enumerate() {
        let Part {
            medium: Medium::Heat,
            pump: Some(root),
            ..
        } = p
        else {
            continue;
        };
        if hidden.contains(&root) || p.parent.as_ref().is_some_and(heat_part) {
            continue;
        }
        let Some(elec) = x.electricity.get(k) else {
            continue;
        };
        let e = pumps.entry(root).or_insert_with(|| (BTreeMap::new(), elec));
        for (h, wh) in x.volume.get(k).into_iter().flatten() {
            *e.0.entry(*h).or_insert(0.0) += wh;
        }
    }
    if pumps.is_empty() {
        return;
    }
    let n = w.days.len();
    let day_of = |hour: i64| w.days.partition_point(|s| *s <= hour).checked_sub(1);
    // Each heat pump's days.
    let mut by_day: Vec<Vec<Sums>> = vec![vec![Sums::default(); n]; pumps.len()];
    for (j, (heat, elec)) in pumps.values().enumerate() {
        for (h, wh) in heat.range(w.from..w.to) {
            if let Some(d) = day_of(*h) {
                by_day[j][d].heat += wh;
            }
        }
        for (h, wh) in elec.range(w.from..w.to) {
            if let Some(d) = day_of(*h) {
                by_day[j][d].electricity += wh;
            }
        }
    }
    let mut total = Cop::default();
    let mut days = vec![Cop::default(); n];
    for pump in &by_day {
        for (d, s) in pump.iter().enumerate() {
            total.add(*s);
            days[d].add(*s);
        }
    }
    total.whole(v);
    if let Some(list) = v.get_mut("days").and_then(Json::as_array_mut) {
        for (step, c) in list.iter_mut().zip(&days) {
            c.day(step);
        }
    }
    if let (Some(ms), Some(list)) = (months, v.get_mut("months").and_then(Json::as_array_mut)) {
        for (&(a, b), step) in ms.iter().zip(list.iter_mut()) {
            let mut c = Cop::default();
            for (d, start) in w.days.iter().enumerate() {
                if (a..b).contains(start) {
                    for pump in &by_day {
                        c.add(pump[d]);
                    }
                }
            }
            c.whole(step);
        }
    }
}

#[cfg(test)]
#[path = "heat_tests.rs"]
mod tests;
