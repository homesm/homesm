//! Costs from quarter-hour prices (docs/contracts/api.md, "Energy", The
//! price, "By the quarter hour"; architecture.md, "Energy"), and the
//! 5-minute rows the grid's low-carbon share is weighed by (low_carbon.rs).
//!
//! An hour whose quarter hours' prices differ (a device tariff's price now
//! moved in it, a time-of-use band begins or ends in it) is priced by its
//! quarter hours for a part with a meter while its 5-minute rows are kept:
//! each quarter hour's energy, the sum of its three 5-minute rows, at that
//! quarter hour's price. The hour's energy stays its hourly row's; only its
//! cost moves: what of it the part's 5-minute rows hold is priced by their
//! quarter hours, a quarter hour of no price row at the hour's price, and
//! the rest (a quarter hour of no row of the part) at the hour's price. An
//! hour that holds less than its 5-minute rows (a cut hour, an hour
//! corrected) takes their prices in proportion. Estimates, an hour whose
//! quarter hours share one price, and an hour older than the 5-minute rows
//! are priced by the hour, as before.
//!
//! Bounded: within the answer's one database call ([`read`]), the price
//! devices' and the share devices' 5-minute rows are read for the hours the
//! 5-minute rows are kept (at most 10 days), then each meter's only for the
//! hours whose quarter hours' prices differ, one part after another, each
//! row folded as it is read: a part keeps, per such hour, the cost of the
//! energy its quarter hours priced and their energy, never its rows.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use homesm_base::time::{HOUR, MINUTE};
use rusqlite::{Connection, params};

use super::closed::{self, Fold, Kind};
use super::low_carbon::{self, Shares, Source};
use super::tariffs::Pricing;
use super::{Counted, How, PriceDevice};
use crate::core::lock;
use crate::history::{self, History, StatRow};

/// A quarter hour.
pub(crate) const QUARTER: i64 = 15 * MINUTE;

/// The 5-minute rows of the value `?3` that start from `?4` to before `?5`,
/// in the quarter hours `?1` to `?2` that `stat_5min` holds (its bucket
/// `q`), oldest first: one seek per quarter hour (db/plans.rs).
pub(crate) fn fives_sql() -> String {
    format!(
        "SELECT start, mean, sum FROM stat_5min WHERE q IN {} AND value_id = ?3
           AND start >= ?4 AND start < ?5 ORDER BY q, start",
        crate::db::buckets_within("stat_5min", "q", "?1", "?2")
    )
}

/// The hourly means of the value `?3` that start from `?4` to before `?5`,
/// in the days `?1` to `?2` that `stat_hour` holds (its bucket `d`), oldest
/// first: one seek per day (db/plans.rs).
pub(crate) fn hour_means_sql() -> String {
    format!(
        "SELECT start, mean FROM stat_hour WHERE d IN {} AND value_id = ?3
           AND start >= ?4 AND start < ?5 ORDER BY d, start",
        crate::db::buckets_within("stat_hour", "d", "?1", "?2")
    )
}

/// The buckets, of `len` each, of the starts from `a` to before `b`.
fn buckets(a: i64, b: i64, len: i64) -> (i64, i64) {
    (a.div_euclid(len), (b - 1).div_euclid(len))
}

/// What an answer reads of 5-minute rows, made before its database call.
#[derive(Debug, Clone)]
pub(crate) struct Ask {
    /// The answer's periods, for the shares' hourly means.
    periods: Vec<(i64, i64)>,
    /// The whole hours of the periods whose 5-minute rows are kept, up to
    /// the hour that runs: `(first, end)`.
    kept: Vec<(i64, i64)>,
    /// What the hours are priced by; none without a tariff.
    pricing: Option<Pricing>,
    /// The price devices used, with the value of their part `now`'s price.
    sources: Vec<(String, i64)>,
    /// The values of the parts counted by a meter.
    meters: Vec<i64>,
    /// The grid part's value, whose quarter hours weigh the share; none for
    /// an answer without the home's figures.
    grid: Option<i64>,
    /// Each kind's share device that reported.
    shares: Vec<Source>,
    /// The instant read at: a value's hours closed by then are read from
    /// what the answers before kept (energy/closed.rs).
    now: i64,
}

impl Ask {
    /// For the answer of `periods` at `now`: priced by `pricing`, whose
    /// device tariffs take their prices from `sources`; its counted parts
    /// `counted`; and the share devices `mix`, given only for an answer
    /// with the home's figures (a grid part).
    pub(super) fn new(
        pricing: Option<&Pricing>,
        sources: &[PriceDevice],
        counted: &[Counted],
        mix: Vec<Source>,
        periods: &[(i64, i64)],
        now: i64,
    ) -> Ask {
        let first = history::five_min_kept_from(now);
        let running_end = now - now.rem_euclid(HOUR) + HOUR;
        let kept = periods
            .iter()
            .map(|&(from, to)| (super::first_hour(from).max(first), to.min(running_end)))
            .filter(|(a, b)| a < b)
            .collect();
        let mut meters: Vec<i64> = counted
            .iter()
            .filter(|c| c.how == How::Meter)
            .filter_map(|c| c.value)
            .collect();
        meters.sort_unstable();
        meters.dedup();
        let grid = counted
            .iter()
            .find(|c| c.role == super::roles::Role::Grid && c.how == How::Meter)
            .and_then(|c| c.value)
            .filter(|_| !mix.is_empty());
        Ask {
            periods: periods.to_vec(),
            kept,
            pricing: pricing.cloned(),
            sources: sources.iter().map(|d| (d.device.clone(), d.now)).collect(),
            meters,
            grid,
            shares: if grid.is_some() {
                mix.into_iter().filter(|s| s.value.is_some()).collect()
            } else {
                Vec::new()
            },
            now,
        }
    }

    /// The whole hours of the kept spans, oldest first.
    fn kept_hours(&self) -> impl Iterator<Item = i64> + '_ {
        self.kept
            .iter()
            .flat_map(|&(a, b)| (0..).map(move |i| a + i * HOUR).take_while(move |h| *h < b))
    }
}

/// What one part's hour priced by its quarter hours holds: the cost of the
/// energy of its quarter hours with a price of their own, that energy, and
/// all its 5-minute rows' energy (above 0), in Wh.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Folded {
    hour: i64,
    cost: f64,
    priced: f64,
    rows: f64,
}

/// What an answer read of 5-minute rows ([`read`]).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Read {
    /// By a meter's value: its hours whose quarter hours' prices differ
    /// and that its 5-minute rows hold energy in, oldest first.
    costs: HashMap<i64, Vec<Folded>>,
    /// The grid part's quarter hours' energy for the hours whose shares
    /// differ within them.
    grid: BTreeMap<i64, [f64; 4]>,
    /// Each kind's shares, fossil-free first.
    shares: Vec<Shares>,
}

impl Read {
    /// The cost of `wh` Wh of the part whose value is `value` in the hour
    /// that starts at `hour`, whose price is `price` per kWh, when the hour
    /// is priced by its quarter hours; none when it is priced as a whole.
    pub(crate) fn cost(&self, value: Option<i64>, hour: i64, wh: f64, price: f64) -> Option<f64> {
        let list = self.costs.get(&value?)?;
        let f = list[list.binary_search_by_key(&hour, |f| f.hour).ok()?];
        // The rows' energy at their quarter hours' prices, a quarter hour
        // without a price of its own at the hour's: per Wh.
        let per_wh = (f.cost + (f.rows - f.priced) / 1000.0 * price) / f.rows;
        let held = wh.min(f.rows);
        Some(held * per_wh + (wh - held) / 1000.0 * price)
    }

    /// The low-carbon share's sums of `drawn` (each hour's energy drawn
    /// from the grid, by its start), each kind's ([`low_carbon::sums`]).
    pub(crate) fn low_carbon_sums(&self, drawn: &[(i64, f64)]) -> Vec<super::days::LowDay> {
        low_carbon::sums(&self.shares, drawn, &self.grid)
    }
}

/// The whole hour a 5-minute row is in, and its quarter hour's place.
fn quarter_of(start: i64) -> (i64, usize) {
    let hour = start - start.rem_euclid(HOUR);
    (
        hour,
        usize::try_from((start - hour) / QUARTER).unwrap_or(0).min(3),
    )
}

/// Whether the known ones of four quarter hours' figures differ.
fn differ(q: &[Option<f64>; 4]) -> bool {
    let mut known = q.iter().flatten();
    known.next().is_some_and(|first| known.any(|x| x != first))
}

/// Runs of hours that follow each other, as spans `(first, end)`.
fn runs(hours: impl IntoIterator<Item = i64>) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for h in hours {
        match out.last_mut() {
            Some(run) if run.1 == h => run.1 = h + HOUR,
            _ => out.push((h, h + HOUR)),
        }
    }
    out
}

/// What is not written yet of a value's periods, by start: those that
/// ended, then the one that runs, a later one in place of an earlier.
fn unwritten(h: &History, value: i64, hour: bool) -> BTreeMap<i64, StatRow> {
    let u = h.unwritten(value, hour);
    u.ended
        .into_iter()
        .chain(u.running)
        .map(|r| (r.start, r))
        .collect()
}

/// Each 5-minute row of `value` in the spans `runs` as the core holds it,
/// oldest first among the stored, then those not written yet (`newer`, in
/// place of a stored one of the same start): `f(start, mean, sum)`.
fn each_five(
    stats: &Connection,
    value: i64,
    runs: &[(i64, i64)],
    newer: &BTreeMap<i64, StatRow>,
    mut f: impl FnMut(i64, Option<f64>, Option<f64>),
) -> Result<(), String> {
    let mut st = stats.prepare_cached(&fives_sql()).map_err(|e| e.to_string())?;
    for &(a, b) in runs {
        let (lo, hi) = buckets(a, b, crate::db::FIVE_BUCKET);
        let mut rows = st
            .query(params![lo, hi, value, a, b])
            .map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let start: i64 = r.get(0).map_err(|e| e.to_string())?;
            if !newer.contains_key(&start) {
                f(
                    start,
                    r.get(1).map_err(|e| e.to_string())?,
                    r.get(2).map_err(|e| e.to_string())?,
                );
            }
        }
        for (start, r) in newer.range(super::span(a, b)) {
            f(*start, r.mean, r.sum);
        }
    }
    Ok(())
}

/// Each quarter hour's mean of a value's 5-minute means, by hour, over
/// `runs`: a quarter hour of no row has none.
fn quarter_means(
    stats: &Connection,
    value: i64,
    runs: &[(i64, i64)],
    newer: &BTreeMap<i64, StatRow>,
) -> Result<BTreeMap<i64, [Option<f64>; 4]>, String> {
    let mut sums: BTreeMap<i64, [(f64, u32); 4]> = BTreeMap::new();
    each_five(stats, value, runs, newer, |start, mean, _| {
        if let Some(x) = mean.filter(|x| x.is_finite()) {
            let (hour, q) = quarter_of(start);
            let s = &mut sums.entry(hour).or_default()[q];
            s.0 += x;
            s.1 += 1;
        }
    })?;
    Ok(sums
        .into_iter()
        .map(|(h, s)| (h, s.map(|(sum, n)| (n > 0).then(|| sum / f64::from(n)))))
        .collect())
}

/// Each quarter hour's energy of a meter's 5-minute rows, by hour, over
/// `runs`: the sum of its rows (each above 0).
fn quarter_energy(
    stats: &Connection,
    value: i64,
    runs: &[(i64, i64)],
    newer: &BTreeMap<i64, StatRow>,
) -> Result<BTreeMap<i64, [f64; 4]>, String> {
    let mut out: BTreeMap<i64, [f64; 4]> = BTreeMap::new();
    each_five(stats, value, runs, newer, |start, _, sum| {
        if let Some(x) = sum.filter(|x| x.is_finite() && *x > 0.0) {
            let (hour, q) = quarter_of(start);
            out.entry(hour).or_default()[q] += x;
        }
    })?;
    Ok(out)
}

/// [`quarter_means`] of `value`'s closed hours from what the answers before
/// kept, the others read (energy/closed.rs).
fn quarter_means_kept(
    stats: &Connection,
    history: &Mutex<History>,
    value: i64,
    runs: &[(i64, i64)],
    (newer, now): (&BTreeMap<i64, StatRow>, i64),
) -> Result<BTreeMap<i64, [Option<f64>; 4]>, String> {
    let folds = closed::folds(
        history,
        (value, Kind::Means),
        runs,
        (now, newer.keys().copied()),
        |runs| {
            Ok(quarter_means(stats, value, runs, newer)?
                .into_iter()
                .map(|(h, q)| (h, Fold::Means(q)))
                .collect())
        },
    )?;
    Ok(folds
        .into_iter()
        .filter_map(|(h, f)| match f {
            Fold::Means(q) => Some((h, q)),
            _ => None,
        })
        .collect())
}

/// [`quarter_energy`] of `value`'s closed hours from what the answers
/// before kept, the others read (energy/closed.rs).
fn quarter_energy_kept(
    stats: &Connection,
    history: &Mutex<History>,
    value: i64,
    runs: &[(i64, i64)],
    (newer, now): (&BTreeMap<i64, StatRow>, i64),
) -> Result<BTreeMap<i64, [f64; 4]>, String> {
    let folds = closed::folds(
        history,
        (value, Kind::Energy),
        runs,
        (now, newer.keys().copied()),
        |runs| {
            Ok(quarter_energy(stats, value, runs, newer)?
                .into_iter()
                .map(|(h, e)| (h, Fold::Energy(e)))
                .collect())
        },
    )?;
    Ok(folds
        .into_iter()
        .filter_map(|(h, f)| match f {
            Fold::Energy(e) => Some((h, e)),
            _ => None,
        })
        .collect())
}

/// A value's hourly means over `periods` as the core holds them: the
/// stored rows, a row not written yet in place of a stored one.
fn hourly_means(
    stats: &Connection,
    value: i64,
    periods: &[(i64, i64)],
    newer: &BTreeMap<i64, StatRow>,
) -> Result<Vec<(i64, f64)>, String> {
    let mut out: BTreeMap<i64, f64> = BTreeMap::new();
    let mut st = stats
        .prepare_cached(&hour_means_sql())
        .map_err(|e| e.to_string())?;
    for &(a, b) in periods {
        let (lo, hi) = buckets(a, b, crate::db::HOUR_BUCKET);
        let rows = st
            .query_map(params![lo, hi, value, a, b], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (start, mean) = row.map_err(|e| e.to_string())?;
            if let Some(x) = mean.filter(|x| x.is_finite() && !newer.contains_key(&start)) {
                out.insert(start, x);
            }
        }
        for (start, r) in newer.range(super::span(a, b)) {
            match r.mean.filter(|x| x.is_finite()) {
                Some(x) => out.insert(*start, x),
                None => out.remove(start),
            };
        }
    }
    Ok(out.into_iter().collect())
}

/// The 5-minute rows an answer needs, read on the database thread inside
/// its one call (`history` for what is not written yet): the quarter hours'
/// prices of the kept hours, each meter's hours priced by them, and each
/// kind's shares with the grid's quarter hours they are weighed by.
pub(crate) fn read(stats: &Connection, history: &Arc<Mutex<History>>, ask: &Ask) -> Result<Read, String> {
    let mut out = Read::default();
    let prices_from = ask.pricing.as_ref().filter(|_| !ask.kept.is_empty());
    let shares_from = !ask.shares.is_empty();
    if prices_from.is_none() && !shares_from {
        return Ok(out);
    }
    // What is not written yet of every value read: a few periods each.
    let (newer_fives, newer_hours) = {
        let h = lock(history);
        let fives: HashMap<i64, BTreeMap<i64, StatRow>> = ask
            .sources
            .iter()
            .map(|(_, v)| *v)
            .chain(ask.meters.iter().copied())
            .chain(ask.shares.iter().filter_map(|s| s.value))
            .map(|v| (v, unwritten(&h, v, false)))
            .collect();
        let hours: HashMap<i64, BTreeMap<i64, StatRow>> = ask
            .shares
            .iter()
            .filter_map(|s| s.value)
            .map(|v| (v, unwritten(&h, v, true)))
            .collect();
        (fives, hours)
    };
    let none = BTreeMap::new();
    let fives = |v: i64| newer_fives.get(&v).unwrap_or(&none);
    // The quarter hours' prices of the kept hours whose quarter hours'
    // prices differ.
    let mut prices: BTreeMap<i64, [Option<f64>; 4]> = BTreeMap::new();
    if let Some(pricing) = prices_from {
        let mut means: HashMap<&str, BTreeMap<i64, [Option<f64>; 4]>> = HashMap::new();
        for (device, v) in &ask.sources {
            means.insert(
                device,
                quarter_means_kept(stats, history, *v, &ask.kept, (fives(*v), ask.now))?,
            );
        }
        for hour in ask.kept_hours() {
            let q = pricing.quarter_prices(hour, |d| means.get(d).and_then(|m| m.get(&hour)));
            if let Some(q) = q.filter(differ) {
                prices.insert(hour, q);
            }
        }
    }
    // Each kind's shares: the period's hourly means, and the quarter hours
    // of the kept hours whose shares differ within them.
    for s in &ask.shares {
        let Some(v) = s.value else { continue };
        let mut quarters = quarter_means_kept(stats, history, v, &ask.kept, (fives(v), ask.now))?;
        quarters.retain(|_, q| differ(q));
        out.shares.push(Shares {
            kind: s.kind,
            device: s.device.clone(),
            hours: hourly_means(stats, v, &ask.periods, newer_hours.get(&v).unwrap_or(&none))?,
            quarters,
        });
    }
    // Each meter's hours priced by their quarter hours, one part at a time,
    // its rows folded as they are read; the grid part's also for the hours
    // its share is weighed by quarter hours in.
    let priced = runs(prices.keys().copied());
    for &v in &ask.meters {
        let is_grid = ask.grid == Some(v);
        let spans = if is_grid {
            let mut hours: Vec<i64> = prices
                .keys()
                .copied()
                .chain(out.shares.iter().flat_map(|s| s.quarters.keys().copied()))
                .collect();
            hours.sort_unstable();
            hours.dedup();
            runs(hours)
        } else {
            priced.clone()
        };
        if spans.is_empty() {
            continue;
        }
        let energy = quarter_energy_kept(stats, history, v, &spans, (fives(v), ask.now))?;
        let mut folded = Vec::with_capacity(energy.len().min(prices.len()));
        for (hour, e) in &energy {
            let rows: f64 = e.iter().sum();
            if let Some(p) = prices.get(hour)
                && rows > 0.0
            {
                let (mut cost, mut with_price) = (0.0, 0.0);
                for (w, x) in e.iter().zip(p) {
                    if let Some(x) = x {
                        cost += w / 1000.0 * x;
                        with_price += w;
                    }
                }
                folded.push(Folded {
                    hour: *hour,
                    cost,
                    priced: with_price,
                    rows,
                });
            }
            if is_grid && out.shares.iter().any(|s| s.quarters.contains_key(hour)) {
                out.grid.insert(*hour, *e);
            }
        }
        if !folded.is_empty() {
            out.costs.insert(v, folded);
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests;
