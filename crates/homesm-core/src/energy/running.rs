//! Water running now, and the flow now of gas and water
//! (docs/contracts/api.md, "Gas and water": a part's flow now, Water
//! running): what `GET /energy`'s `media.water.running`, the live topic's
//! `water` and `gas` (T3) and the Energy device's `water_continuous_minutes`
//! (T4), which a leak alert reads, all take from here.
//!
//! A moment of flow is a water or gas part's `flow` reading above 0, or a
//! `volume` reading above the one before it, read at most 2 minutes after it
//! (a meter that reports its volume less often never runs by its volume). A
//! part runs from a moment of flow that comes more than 2 minutes after the
//! one before it, or with none before it (its `since`), and goes on while
//! each next one comes within 2 minutes; a pause of more than 2 minutes ends
//! the run, and while a pause of up to 2 minutes lasts the part still runs
//! with its flow now 0. Its flow now is its `flow` reading when it has one
//! read within the last 2 minutes, else 0; for a part without `flow`, while
//! it runs, its last volume reading's rise over the one before, in litres a
//! minute. The home's water runs while one of its top-level water parts the
//! person may see runs: since the earliest start of those running.
//!
//! The moments are kept in memory, in the model ([`Runs`], heard as each
//! reading comes in), never stored: after a restart a run starts again at
//! its first moment.

use std::collections::HashMap;

use homesm_base::Data;
use homesm_base::time::{MINUTE, format_rfc3339};
use serde_json::{Value as Json, json};

use super::media::{self, Medium, Part};
use super::roles::{self, Node, Tree};
use super::round;
use crate::api::Principal;
use crate::model::{Model, Right, ValueKey, ValueState};

/// The longest pause within a run, and the oldest a flow reading counts.
pub const PAUSE: i64 = 2 * MINUTE;
/// The gas and water parts whose moments are kept, at most; a part beyond
/// them never runs.
pub const MAX_TRACKED: usize = 2_000;

/// A part's moments of flow.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Track {
    /// The first and the last moment of its latest run.
    run: Option<(i64, i64)>,
    /// Its last volume reading's rise over the one before it, in litres a
    /// minute; 0 when the one before was more than [`PAUSE`] before it.
    rate: f64,
}

impl Track {
    /// A moment of flow at `at`: the run goes on within [`PAUSE`] of its
    /// last moment, else a new one starts. An older moment changes nothing.
    fn moment(&mut self, at: i64) {
        self.run = match self.run {
            Some((since, last)) if at >= last && at - last <= PAUSE => Some((since, at)),
            Some(run) if at < run.1 => Some(run),
            _ => Some((at, at)),
        };
    }

    /// The start of its run going on at `now`.
    fn since(&self, now: i64) -> Option<i64> {
        self.run
            .filter(|(_, last)| now - last <= PAUSE)
            .map(|(since, _)| since)
    }
}

/// The moments of flow of every gas and water part, by part, in memory only.
#[derive(Debug, Clone, Default)]
pub struct Runs(HashMap<(String, String), Track>);

impl Runs {
    /// A reading of a value heard at `at`, `old` the value it replaces: a gas
    /// or water meter's `flow` above 0, or its `volume` above the one read
    /// at most [`PAUSE`] before, is a moment of flow. Any other value is
    /// passed over at once.
    pub fn heard(&mut self, key: &ValueKey, old: Option<&ValueState>, data: &Data, at: i64) {
        let (device, part, cap, value) = &**key;
        if cap != Medium::Water.capability() && cap != Medium::Gas.capability() {
            return;
        }
        let Some(x) = data.as_f64() else { return };
        let k = (device.clone(), part.clone());
        if !self.0.contains_key(&k) && self.0.len() >= MAX_TRACKED {
            return;
        }
        match value.as_str() {
            "flow" if x > 0.0 => self.0.entry(k).or_default().moment(at),
            "volume" => {
                let before = old.and_then(|o| o.data.as_f64().map(|v| (o.at, v)));
                // A reading no newer than the one before changes nothing.
                if before.is_some_and(|(t0, _)| at <= t0) {
                    return;
                }
                let t = self.0.entry(k).or_default();
                match before {
                    Some((t0, v0)) if at > t0 && at - t0 <= PAUSE => {
                        let rise = x - v0;
                        t.rate = rise.max(0.0) / ((at - t0) as f64 / MINUTE as f64);
                        if rise > 0.0 {
                            t.moment(at);
                        }
                    }
                    _ => t.rate = 0.0,
                }
            }
            _ => {}
        }
    }
}

impl Runs {
    /// A device gone: its parts' moments go with it, so they take no place
    /// among the [`MAX_TRACKED`].
    pub fn forget(&mut self, device: &str) {
        self.0.retain(|(d, _), _| d != device);
    }

    /// How many parts' moments are kept.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A run going on: its start and the whole minutes from it to now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub since: i64,
    pub minutes: i64,
}

/// The home's water now through its top-level water parts the person may
/// see.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Water {
    /// Their flows now, added, in litres a minute.
    pub flow_l_min: f64,
    /// While water runs.
    pub run: Option<Run>,
}

impl Water {
    /// The live topic's `water`: the flow now, and while water runs its
    /// minutes and since (minutes 0 otherwise).
    pub fn live(&self) -> Json {
        let mut v = json!({
            "flow_l_min": round(self.flow_l_min, 3),
            "minutes": self.run.map_or(0, |r| r.minutes),
        });
        if let Some(r) = self.run {
            v["since"] = json!(format_rfc3339(r.since));
        }
        v
    }

    /// `GET /energy`'s `media.water.running`: only while water runs.
    pub fn running(&self) -> Option<Json> {
        self.run.map(|r| {
            json!({
                "flow_l_min": round(self.flow_l_min, 3),
                "minutes": r.minutes,
                "since": format_rfc3339(r.since),
            })
        })
    }
}

/// A part's flow now, in litres a minute, and the start of its run going on.
fn part_now(m: &Model, p: &Part, now: i64) -> (f64, Option<i64>) {
    let track = m.runs.0.get(&(p.at.device.clone(), p.at.part.clone()));
    let since = track.and_then(|t| t.since(now));
    let flow = if p.flow {
        m.values
            .get(&(
                p.at.device.clone(),
                p.at.part.clone(),
                p.medium.capability().to_owned(),
                "flow".to_owned(),
            ))
            .filter(|v| now - v.at <= PAUSE)
            .and_then(|v| v.data.as_f64())
            .map_or(0.0, |f| f.max(0.0))
    } else if since.is_some() {
        track.map_or(0.0, |t| t.rate)
    } else {
        0.0
    };
    (flow, since)
}

/// The parts of `medium` at the top for the person now: those they may see
/// in force now (a meter replaced counts until its swap), with no part they
/// may see in force now above them (energy/roles.rs, `Tree::view`, the tree
/// from every part of the medium).
fn top_now(parts: &[Part], medium: Medium, now: i64) -> Vec<&Part> {
    let all: Vec<&Part> = parts.iter().filter(|p| p.medium == medium).collect();
    let swaps = media::swaps_of(&all);
    let hour = roles::hour_of(now);
    let nodes: Vec<Node> = all
        .iter()
        .map(|p| Node {
            at: p.at.clone(),
            parent: p.parent.clone(),
            hours: Vec::new(),
            estimated: false,
        })
        .collect();
    let shown: Vec<bool> = all.iter().map(|p| p.visible && p.in_force(hour)).collect();
    let levels = Tree::of(&nodes, &swaps).view(&shown, hour);
    all.into_iter()
        .zip(shown.iter().zip(&levels))
        .filter(|(_, (s, l))| **s && l.under.is_none())
        .map(|(p, _)| p)
        .collect()
}

/// The home's water now from the parts `media::gather` found (the person's
/// view): none without a water part they may see.
pub fn water_of(m: &Model, parts: &[Part], now: i64) -> Option<Water> {
    if !parts.iter().any(|p| p.medium == Medium::Water && p.visible) {
        return None;
    }
    let (mut flow, mut since) = (0.0, None::<i64>);
    for p in top_now(parts, Medium::Water, now) {
        let (f, s) = part_now(m, p, now);
        flow += f;
        if let Some(s) = s {
            since = Some(since.map_or(s, |x| x.min(s)));
        }
    }
    Some(Water {
        flow_l_min: flow,
        run: since.map(|s| Run {
            since: s,
            minutes: (now - s).max(0) / MINUTE,
        }),
    })
}

/// The flow of gas now, in litres a minute, through the top-level gas parts
/// of `parts` the person may see: none without a gas part they may see.
pub fn gas_of(m: &Model, parts: &[Part], now: i64) -> Option<f64> {
    parts
        .iter()
        .any(|p| p.medium == Medium::Gas && p.visible)
        .then(|| {
            top_now(parts, Medium::Gas, now)
                .into_iter()
                .map(|p| part_now(m, p, now).0)
                .sum()
        })
}

/// The home's water now at `now` through its top-level water parts that
/// `sees` lets be seen (by device id): none without such a part. The Energy
/// device asks with every device seen, the home's own view, and gives
/// `run.minutes` as `water_continuous_minutes` (0 while none runs).
pub fn water(m: &Model, home: &str, sees: &dyn Fn(&str) -> bool, now: i64) -> Option<Water> {
    water_of(m, &media::gather(m, home, sees, None), now)
}

/// The flow of gas now through the home's top-level gas parts that `sees`
/// lets be seen, in litres a minute; none without such a part.
pub fn gas(m: &Model, home: &str, sees: &dyn Fn(&str) -> bool, now: i64) -> Option<f64> {
    gas_of(m, &media::gather(m, home, sees, None), now)
}

/// The live topic's `water` and `gas` (`EnergyLive`) for `p` at `now`,
/// each only while the home has a part of that role they may see.
pub fn live(m: &Model, p: &Principal, now: i64) -> (Option<Json>, Option<Json>) {
    let parts = media::gather(m, &p.home, &|d| p.device_right(m, d) >= Right::See, None);
    (
        water_of(m, &parts, now).map(|w| w.live()),
        gas_of(m, &parts, now).map(|f| json!({ "flow_l_min": round(f, 3) })),
    )
}

#[cfg(test)]
#[path = "running_tests.rs"]
mod tests;
