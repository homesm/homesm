//! The grid's low-carbon share (docs/contracts/api.md, "Energy", The grid's
//! low-carbon share and Live; architecture.md, "Energy"): of the energy a
//! period drew from the grid, from the hourly means of a device's
//! `grid_mix` share, or its quarter hours' where both the drawn energy's
//! 5-minute rows and the share's are kept (read by quarters.rs), weighted by
//! what was drawn; and of the moment, for the live topic ([`now`]).
//!
//! The device of each kind of share is the first by id of the
//! installation's whose part has that value of `grid_mix`: a share is the
//! grid's, like a price, so it is read in any home. A period takes one kind,
//! the one whose hours with a share hold more of the energy drawn,
//! fossil-free on a tie; the hours with energy drawn and no share of it are
//! counted apart, never as 0.

use std::collections::BTreeMap;

use homesm_base::Quality;
use serde_json::{Value as Json, json};

use super::days::LowDay;
use crate::model::Model;

/// The capability of a device that gives the grid's shares.
pub(crate) const GRID_MIX: &str = "grid_mix";

/// A kind of share, in the order a tie and the live share prefer them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Renewables and nuclear.
    FossilFree,
    /// Wind, solar, hydro, biomass and geothermal.
    Renewable,
}

/// The kinds, fossil-free first.
pub(crate) const KINDS: [Kind; 2] = [Kind::FossilFree, Kind::Renewable];

impl Kind {
    /// Its value of `grid_mix`, and its word in the API.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::FossilFree => "fossil_free",
            Kind::Renewable => "renewable",
        }
    }
}

/// The device a kind of share is read from: its part with the share, and
/// its value's number once it reported one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Source {
    pub(crate) kind: Kind,
    pub(crate) device: String,
    pub(crate) part: String,
    pub(crate) value: Option<i64>,
}

/// Each kind's device, fossil-free first: of the installation's devices
/// whose part has `grid_mix` with that value, the first by id (its first
/// such part); a kind no device gives is left out.
pub(crate) fn sources(m: &Model) -> Vec<Source> {
    KINDS
        .iter()
        .filter_map(|&kind| {
            m.devices.values().find_map(|d| {
                let part = d.info.parts.iter().find(|p| {
                    d.part_capability(&p.part, GRID_MIX)
                        .is_some_and(|c| c.values.iter().any(|v| v == kind.as_str()))
                })?;
                let key = (
                    d.id.clone(),
                    part.part.clone(),
                    GRID_MIX.to_owned(),
                    kind.as_str().to_owned(),
                );
                Some(Source {
                    kind,
                    device: d.id.clone(),
                    part: part.part.clone(),
                    value: m.value_ids.get(&key).copied(),
                })
            })
        })
        .collect()
}

/// The grid's low-carbon share now, for the live topic's `grid`
/// (`EnergyLowCarbonNow`): the fossil-free share of its device while it is
/// fresh, else the renewable one, as the device gives it; null when neither
/// is known (unknown, unavailable, or stale: past the freshness its device
/// gives it). From the model alone, so the live topic calls it under the
/// model's lock.
pub fn now(m: &Model) -> Json {
    for s in sources(m) {
        let key = (
            s.device.clone(),
            s.part.clone(),
            GRID_MIX.to_owned(),
            s.kind.as_str().to_owned(),
        );
        let Some(v) = m.values.get(&key).filter(|v| v.quality == Quality::Fresh) else {
            continue;
        };
        if let Some(x) = v.data.as_f64().filter(|x| x.is_finite()) {
            return json!({
                "share": super::round(x.clamp(0.0, 100.0), 1),
                "kind": s.kind.as_str(),
                "source": s.device,
            });
        }
    }
    Json::Null
}

/// One kind's shares over a period, as read for an answer (quarters.rs).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shares {
    pub(crate) kind: Kind,
    pub(crate) device: String,
    /// Each hour's mean share, by the hour's start, oldest first.
    pub(crate) hours: Vec<(i64, f64)>,
    /// For the hours whose quarter hours' shares differ, while the
    /// device's 5-minute rows are kept: each quarter hour's mean share
    /// (none for a quarter hour of no row).
    pub(crate) quarters: BTreeMap<i64, [Option<f64>; 4]>,
}

impl Shares {
    /// The mean share of the hour that starts at `hour`, if there is one.
    fn at(&self, hour: i64) -> Option<f64> {
        self.hours
            .binary_search_by_key(&hour, |(h, _)| *h)
            .ok()
            .map(|i| self.hours[i].1)
    }

    /// Of `e` Wh drawn in the hour that starts at `hour`, at the hour's
    /// share `share`, the low-carbon Wh: by its quarter hours where both
    /// the grid's quarter hours' energy (`grid`, the sums of their 5-minute
    /// rows) and the share's are kept, what of the hour those rows hold at
    /// their quarter hours' shares (a quarter hour of no share at the
    /// hour's), the rest at the hour's share.
    fn low(&self, hour: i64, e: f64, share: f64, grid: &BTreeMap<i64, [f64; 4]>) -> f64 {
        let (Some(q), Some(g)) = (self.quarters.get(&hour), grid.get(&hour)) else {
            return e * share;
        };
        let rows: f64 = g.iter().sum();
        if rows <= 0.0 {
            return e * share;
        }
        let profile = g.iter().zip(q).map(|(w, s)| w * s.unwrap_or(share)).sum::<f64>() / rows;
        let held = e.min(rows);
        held * profile + (e - held) * share
    }
}

/// Each kind's sums over `drawn` (each hour's drawn energy in Wh, by the
/// hour's start), fossil-free first: the energy drawn in the hours with a
/// share, what of it was low-carbon, and the hours with energy drawn and
/// no share; `grid` the grid's quarter hours' energy for the hours whose
/// shares differ within them. A day's, kept with its document (days.rs),
/// or a period's.
pub(crate) fn sums(shares: &[Shares], drawn: &[(i64, f64)], grid: &BTreeMap<i64, [f64; 4]>) -> Vec<LowDay> {
    shares
        .iter()
        .map(|s| {
            let (mut covered, mut low, mut missing) = (0.0, 0.0, 0);
            for &(hour, e) in drawn.iter().filter(|(_, e)| *e > 0.0) {
                match s.at(hour) {
                    Some(share) => {
                        covered += e;
                        low += s.low(hour, e, share, grid);
                    }
                    None => missing += 1,
                }
            }
            LowDay {
                kind: s.kind.as_str().to_owned(),
                source: s.device.clone(),
                covered_wh: covered,
                low_wh: low,
                missing,
            }
        })
        .collect()
}

/// The low-carbon share of the energy drawn from the grid over the days
/// whose sums are `days` (`EnergyLowCarbon`): of the kinds, the one whose
/// hours with a share hold more of the energy drawn, fossil-free on a tie,
/// its source the newest day's; none when no hour with energy drawn has a
/// share.
pub(crate) fn pick(days: &[LowDay]) -> Option<Json> {
    let mut best: Option<(f64, f64, u32, &str, Kind)> = None;
    for kind in KINDS {
        let (mut covered, mut low, mut missing, mut source) = (0.0, 0.0, 0, None);
        for d in days.iter().filter(|d| d.kind == kind.as_str()) {
            covered += d.covered_wh;
            low += d.low_wh;
            missing += d.missing;
            source = Some(d.source.as_str());
        }
        if let Some(source) = source
            && covered > 0.0
            && best.is_none_or(|b| covered > b.0)
        {
            best = Some((covered, low, missing, source, kind));
        }
    }
    let (covered, low, missing, source, kind) = best?;
    Some(json!({
        "share": super::round((low / covered).clamp(0.0, 100.0), 1),
        "kind": kind.as_str(),
        "source": source,
        "hours_missing": missing,
    }))
}
