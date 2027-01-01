//! Usual (docs/contracts/api.md, "Energy", Usual): what the home usually
//! uses by a moment of a day. For a local day and a local clock time on it
//! (the end of the day for a day that has ended), the days it rests on are
//! the same weekday in each of the 6 weeks before; a day the home spent at
//! least half of, from midnight to that clock time, in Holiday or Away
//! (presence/modes.rs) is left out, and so is a day with no data: no part
//! counted for the person has an hourly row in it (a meter's sums, an
//! estimate's time on; constant estimates and load helpers have none). The
//! usual is the median of the days' figures from their midnight to the same
//! local clock time, the hour that holds it pro rata; with fewer than 2
//! days it is not known. A period's usual is the sum of its begun days',
//! over at most 31 days. Worked out when asked, the days a usual by a
//! clock time rests on read from memory (usual_days.rs).
//!
//! Every figure comes from one provider, [`days_figures`], which asks
//! `GET /energy`'s figures (energy.rs, `span_figures`) for the person, so
//! each figure is theirs (the devices they may see, Decisions 25 and 27):
//! the fields of its contract a usual reads (`measured_wh`,
//! `estimated_wh`, `energy_cost`, `currency`, `parts`), worked out as the
//! answer works them out, every span of the days asked from one read of
//! the rows.

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::time::{HOUR, SECOND};
use homesm_base::tz::TimeZone;

use super::{How, SpanFigures, first_hour, gather, span_figures};
use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::history;
use crate::presence::modes;

/// The weeks before a day whose same weekday it rests on.
pub const WEEKS: i64 = 6;
/// The fewest days a usual is known from.
pub const MIN_DAYS: usize = 2;
/// A day is left out when at least this share of it, from midnight to the
/// clock time, was spent in Holiday or Away.
pub(super) const AWAY: f64 = 0.5;
/// The most days a period's usual sums: each is six reads of `GET /energy`.
pub const MAX_PERIOD_DAYS: usize = 31;

/// A part, by its device and its part.
pub(crate) type PartId = (String, String);

/// The figures of a span: its energy, measured and estimated, and the
/// energy's cost without the standing charges (none without a price).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Figure {
    pub measured_wh: f64,
    pub estimated_wh: f64,
    pub cost: Option<f64>,
}

impl Figure {
    /// The energy, measured and estimated together.
    pub fn wh(&self) -> f64 {
        self.measured_wh + self.estimated_wh
    }

    /// This and `share` of `other`.
    fn plus(self, other: Figure, share: f64) -> Figure {
        Figure {
            measured_wh: self.measured_wh + share * other.measured_wh,
            estimated_wh: self.estimated_wh + share * other.estimated_wh,
            cost: match (self.cost, other.cost) {
                (Some(a), Some(b)) => Some(a + share * b),
                (a, b) => a.or(b.map(|b| share * b)),
            },
        }
    }
}

/// A part's figures: its energy and its cost (none without a price).
pub(crate) type PartFigure = (f64, Option<f64>);

/// A local day's figures from its midnight to a moment.
#[derive(Debug, Clone, Default)]
pub(crate) struct DayFigures {
    /// The home's, the hour that holds the moment pro rata, or as counted
    /// so far while it runs.
    pub home: Figure,
    /// Each part named to the person, by the whole hours up to the hour
    /// that holds the moment.
    pub parts: BTreeMap<PartId, PartFigure>,
    /// For an energy-from-power helper among `parts`: the part it counts.
    pub counts: BTreeMap<PartId, PartId>,
    /// The currency of the costs, without a price none.
    pub currency: Option<String>,
}

/// A usual: the home's figures, how many days it rests on, and each part's.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Usual {
    pub home: Figure,
    pub days: usize,
    pub parts: BTreeMap<PartId, PartFigure>,
}

/// A day's usual, and the days it rests on (local day numbers, newest
/// first): the usual is known once they are [`MIN_DAYS`] or more. `nothing`
/// when the person sees no part with hourly rows: then it never is.
#[derive(Debug, Clone)]
pub(crate) struct DayUsual {
    pub usual: Option<Usual>,
    pub kept: Vec<i64>,
    pub nothing: bool,
}

/// The local clock time of `t`, in milliseconds since a midnight by the
/// clock (14:20 is 14 h 20 min also on a day the clocks change).
pub(crate) fn clock_of(tz: &TimeZone, t: i64) -> i64 {
    let c = tz.civil(t);
    (i64::from(c.hour) * 3600 + i64::from(c.minute) * 60 + i64::from(c.second)) * SECOND + i64::from(c.milli)
}

/// The instant of the local clock time `clock` on local day `day`, the
/// next midnight for none (the end of the day). A clock time that does not
/// exist that day takes the first after it (02:30 the night the clocks go
/// from 02:00 to 03:00: 03:00), one that comes twice its first.
pub(crate) fn moment(tz: &TimeZone, day: i64, clock: Option<i64>) -> i64 {
    let Some(clock) = clock else {
        return tz.at_day_time(day + 1, 0);
    };
    let t = tz.at_day_time(day, (clock / SECOND) as u32) + clock % SECOND;
    // In the hour skipped, the zone gives the time as far after the change:
    // the change itself is the first moment after the time asked.
    let gap = clock_of(tz, t) - clock;
    if gap <= 0 || tz.local_day(t) != day {
        return t;
    }
    let after = tz.offset_at(t);
    let (mut lo, mut hi) = ((t - gap).div_euclid(SECOND), t.div_euclid(SECOND));
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if tz.offset_at(mid * SECOND) == after {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi * SECOND
}

/// A span's home figures (`GET /energy`'s `measured_wh`, `estimated_wh`
/// and `energy_cost`).
fn figure_of(v: &SpanFigures) -> Figure {
    Figure {
        measured_wh: v.measured_wh,
        estimated_wh: v.estimated_wh,
        cost: v.energy_cost,
    }
}

/// A day's spans: its whole hours, and the hour that holds its moment with
/// that hour's share.
type DaySpans = (Option<(i64, i64)>, Option<(i64, f64)>);

/// The spans local day `day`'s figures to `until` are made of (none: the
/// whole day) at `now` ([`day_figures`]).
pub(super) fn spans_of(tz: &TimeZone, day: i64, until: Option<i64>, now: i64) -> DaySpans {
    let first = first_hour(tz.at_day_time(day, 0));
    let end = first_hour(tz.at_day_time(day + 1, 0));
    match until {
        None => ((first < end).then_some((first, end)), None),
        Some(c) => {
            let hour = c - c.rem_euclid(HOUR);
            let share = if hour + HOUR > now {
                1.0
            } else {
                (c - hour) as f64 / HOUR as f64
            };
            (
                (hour > first).then_some((first, hour)),
                (hour >= first && share > 0.0).then_some((hour, share)),
            )
        }
    }
}

/// The figures of local day `day` from its midnight to the moment `until`
/// (none: the whole day) as `p` is given them: the provider every usual and
/// the headline read.
///
/// The home's: the whole hours from the day's first (of UTC, as the
/// statistics are kept; the first at or after midnight) to the hour that
/// holds the moment, and that hour's share of its own, the minutes up to
/// the moment over 60, or all of it while it has not ended by `now`, as
/// it is counted so far. The parts': by the whole hours alone.
///
/// Its spans are worked out with those of the other days asked with it
/// ([`days_figures`]).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn day_figures(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    day: i64,
    until: Option<i64>,
    now: i64,
) -> Result<DayFigures, ApiError> {
    Ok(days_figures(core, p, tz, &[(day, until)], now)
        .await?
        .pop()
        .unwrap_or_default())
}

/// [`day_figures`] of each of the local days `asks` (each with its moment,
/// none for the whole day), in their order, all their spans read at once.
pub(crate) async fn days_figures(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    asks: &[(i64, Option<i64>)],
    now: i64,
) -> Result<Vec<DayFigures>, ApiError> {
    let mut spans = Vec::new();
    let mut each = Vec::with_capacity(asks.len());
    for &(day, until) in asks {
        let (whole, cut) = spans_of(tz, day, until, now);
        let whole = whole.map(|w| {
            spans.push(w);
            spans.len() - 1
        });
        let cut = cut.map(|(hour, share)| {
            spans.push((hour, hour + HOUR));
            (spans.len() - 1, share)
        });
        each.push((whole, cut));
    }
    let figures = match spans.is_empty() {
        true => Vec::new(),
        false => span_figures(core, p, &spans, now).await?,
    };
    Ok(each
        .into_iter()
        .map(|(whole, cut)| {
            assemble(
                whole.and_then(|i| figures.get(i)),
                cut.and_then(|(i, share)| Some((figures.get(i)?, share))),
            )
        })
        .collect())
}

/// A day's figures from those of its whole hours and of the hour that
/// holds its moment, with that hour's share.
pub(super) fn assemble(whole: Option<&SpanFigures>, cut: Option<(&SpanFigures, f64)>) -> DayFigures {
    let mut d = DayFigures::default();
    if let Some(v) = whole {
        d.home = figure_of(v);
        d.currency.clone_from(&v.currency);
        for x in &v.parts {
            let id = (x.device.clone(), x.part.clone());
            d.parts.insert(id.clone(), (x.wh, x.cost));
            if let Some(counts) = &x.counts {
                d.counts.insert(id, counts.clone());
            }
        }
    }
    if let Some((v, share)) = cut {
        d.home = d.home.plus(figure_of(v), share);
        d.currency = d.currency.or_else(|| v.currency.clone());
    }
    d
}

/// What one person's run of many usuals reads once (the digest: a month's
/// days and the 6 weeks before them, about 73 days): the values whose rows
/// say a day has data, whether each day has data, and each closed day's
/// figures, whole. A cut day (a clock time) is read each time it is asked.
#[derive(Debug, Default)]
pub(crate) struct Memo {
    values: Option<Vec<i64>>,
    data: BTreeMap<i64, bool>,
    whole: BTreeMap<i64, DayFigures>,
}

impl Memo {
    /// The values of [`row_values`], read once.
    fn values(&mut self, core: &Core, p: &Principal) -> Vec<i64> {
        self.values.get_or_insert_with(|| row_values(core, p)).clone()
    }

    /// Each day's figures from its midnight to its moment (none: the whole
    /// day), in their order, a whole day's read once: those not read yet
    /// at once.
    async fn figures(
        &mut self,
        core: &Arc<Core>,
        p: &Principal,
        tz: &TimeZone,
        asks: &[(i64, Option<i64>)],
        now: i64,
    ) -> Result<Vec<DayFigures>, ApiError> {
        let unread: Vec<(i64, Option<i64>)> = asks
            .iter()
            .filter(|(d, until)| until.is_some() || !self.whole.contains_key(d))
            .copied()
            .collect();
        let mut read = days_figures(core, p, tz, &unread, now).await?.into_iter();
        let mut out = Vec::with_capacity(asks.len());
        for &(d, until) in asks {
            let kept = until.is_none().then(|| self.whole.get(&d).cloned()).flatten();
            let f = match kept {
                Some(f) => f,
                None => {
                    let f = read.next().unwrap_or_default();
                    if until.is_none() {
                        self.whole.insert(d, f.clone());
                    }
                    f
                }
            };
            out.push(f);
        }
        Ok(out)
    }
}

/// The values whose hourly rows say that a day has data for `p`: of the
/// parts counted for them, a meter's sums and an estimate's time on. A
/// constant estimate and a load helper have no rows, nor any value here.
pub(super) fn row_values(core: &Core, p: &Principal) -> Vec<i64> {
    let m = lock(&core.model);
    let mut out: Vec<i64> = gather(&m, p, None)
        .counted
        .iter()
        // The parts the person sees (the others are in the structure too).
        .filter(|c| c.visible && !matches!(c.how, How::Constant { .. }))
        .filter_map(|c| c.value)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Which local days have data: an hourly row of any of `values` in one of
/// the day's hours (of UTC, from the first at or after its midnight), as
/// the history readers give them, stored or not written yet; one read of a
/// row at most per value and day, on the database thread.
pub(super) async fn with_data(
    core: &Arc<Core>,
    tz: &TimeZone,
    values: Vec<i64>,
    days: &[i64],
) -> Result<Vec<bool>, ApiError> {
    let spans: Vec<(i64, i64)> = days
        .iter()
        .map(|d| {
            (
                first_hour(tz.at_day_time(*d, 0)),
                first_hour(tz.at_day_time(*d + 1, 0)),
            )
        })
        .collect();
    let shared = core.history.clone();
    Ok(core
        .db
        .call(move |dbs| {
            let mut out = Vec::with_capacity(spans.len());
            for (from, to) in spans {
                let mut any = false;
                for &v in &values {
                    if from < to
                        && !history::read_series(dbs, &shared, v, (from, to - 1), true, 1)?
                            .rows
                            .is_empty()
                    {
                        any = true;
                        break;
                    }
                }
                out.push(any);
            }
            Ok(out)
        })
        .await?)
}

/// The median of figures; 0 of none.
fn median(mut xs: Vec<f64>) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.sort_by(f64::total_cmp);
    let n = xs.len();
    if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    }
}

/// The usual of the days' figures: none of fewer than [`MIN_DAYS`]. The
/// energy is the median of the days' energy, split into measured and
/// estimated as the middle day is (the mean of the two middle days with an
/// even number), so the two add up to it; the cost is the median of the
/// days' costs. Each part's is the median of its figures, 0 on a day it
/// counted nothing.
pub(crate) fn usual_of(days: &[DayFigures]) -> Option<Usual> {
    if days.len() < MIN_DAYS {
        return None;
    }
    let mut by: Vec<&Figure> = days.iter().map(|d| &d.home).collect();
    by.sort_by(|a, b| a.wh().total_cmp(&b.wh()));
    let n = by.len();
    let middle: &[&Figure] = if n % 2 == 1 {
        &by[n / 2..=n / 2]
    } else {
        &by[n / 2 - 1..=n / 2]
    };
    let mean = |f: fn(&Figure) -> f64| middle.iter().map(|x| f(x)).sum::<f64>() / middle.len() as f64;
    let priced = days.iter().all(|d| d.home.cost.is_some());
    let cost = priced.then(|| median(days.iter().filter_map(|d| d.home.cost).collect()));
    let ids: std::collections::BTreeSet<&PartId> = days.iter().flat_map(|d| d.parts.keys()).collect();
    let parts = ids
        .into_iter()
        .map(|id| {
            let of = |f: fn(&PartFigure) -> f64| {
                median(days.iter().map(|d| d.parts.get(id).map_or(0.0, f)).collect())
            };
            let wh = of(|x| x.0);
            (id.clone(), (wh, priced.then(|| of(|x| x.1.unwrap_or(0.0)))))
        })
        .collect();
    Some(Usual {
        home: Figure {
            measured_wh: mean(|f| f.measured_wh),
            estimated_wh: mean(|f| f.estimated_wh),
            cost,
        },
        days: n,
        parts,
    })
}

/// Local day `day`'s usual up to the local clock time `clock` (none: the
/// whole day), for `p`: of the same weekday in each of the [`WEEKS`] weeks
/// before, those that have data (an hourly row of a part counted for `p`)
/// and that the home spent less than half of, from midnight to that clock
/// time, in Holiday or Away (a moment before the record of the modes began
/// counts as neither).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn of_day(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    day: i64,
    clock: Option<i64>,
    now: i64,
) -> Result<DayUsual, ApiError> {
    of_day_with(core, p, tz, day, clock, now, &mut Memo::default()).await
}

/// [`of_day`], reading through `memo` (one person's) what it read before.
pub(crate) async fn of_day_with(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    day: i64,
    clock: Option<i64>,
    now: i64,
    memo: &mut Memo,
) -> Result<DayUsual, ApiError> {
    Ok(of_day_and(core, p, tz, (day, clock, now), memo, &[]).await?.0)
}

/// [`of_day_with`], with the figures of the days `also` ([`day_figures`]'s,
/// each with its moment) read in the same read as the usual's: the
/// headline's today.
pub(crate) async fn of_day_and(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    (day, clock, now): (i64, Option<i64>, i64),
    memo: &mut Memo,
    also: &[(i64, Option<i64>)],
) -> Result<(DayUsual, Vec<DayFigures>), ApiError> {
    let values = memo.values(core, p);
    if values.is_empty() {
        let nothing = DayUsual {
            usual: None,
            kept: Vec::new(),
            nothing: true,
        };
        return Ok((nothing, days_figures(core, p, tz, also, now).await?));
    }
    let days: Vec<i64> = (1..=WEEKS).map(|k| day - 7 * k).collect();
    let (from, to) = (tz.at_day_time(day - 7 * WEEKS, 0), tz.at_day_time(day, 0));
    let home = p.home.clone();
    // Holiday and Away, and the day from which the rollup makes the home's
    // days again.
    let (changes, mark) = core
        .db
        .call(move |dbs| {
            Ok((
                modes::read(dbs, &home, from, to)?,
                super::days::mark_of(&dbs.stats, &home)?,
            ))
        })
        .await?;
    // A usual by a clock time reads its days' hours kept in memory
    // (usual_days.rs).
    let kept = match clock {
        Some(_) => super::usual_days::days(core, p, tz, (&values, mark), &days, now).await?,
        None => None,
    };
    if kept.is_none() {
        let unread: Vec<i64> = days
            .iter()
            .filter(|d| !memo.data.contains_key(d))
            .copied()
            .collect();
        if !unread.is_empty() {
            let read = with_data(core, tz, values, &unread).await?;
            memo.data.extend(unread.into_iter().zip(read));
        }
    }
    let mut asks = also.to_vec();
    // Each day the usual rests on: its figures from its hours, or asked.
    let mut each: Vec<(i64, Option<DayFigures>)> = Vec::new();
    for (i, &d) in days.iter().enumerate() {
        let (has, hours) = match &kept {
            Some(k) => (k[i].data, k[i].hours.clone()),
            None => (memo.data.get(&d).copied().unwrap_or(false), None),
        };
        let (midnight, until) = (tz.at_day_time(d, 0), moment(tz, d, clock));
        if !has || modes::away_share(&changes, midnight, until) >= AWAY {
            continue;
        }
        let until = clock.map(|_| until);
        match hours {
            Some(h) => each.push((d, Some(super::usual_days::day_figures(&h, tz, d, until, now)))),
            None => {
                asks.push((d, until));
                each.push((d, None));
            }
        }
    }
    let mut figures = memo.figures(core, p, tz, &asks, now).await?;
    let mut read = figures.split_off(also.len().min(figures.len())).into_iter();
    let rest: Vec<DayFigures> = each
        .iter_mut()
        .map(|(_, f)| f.take().unwrap_or_else(|| read.next().unwrap_or_default()))
        .collect();
    let kept = each.iter().map(|(d, _)| *d).collect();
    let usual = DayUsual {
        usual: usual_of(&rest),
        kept,
        nothing: false,
    };
    Ok((usual, figures))
}

/// The spans of past days whose home figures were read, kept: closed days
/// do not change (device.rs keeps them for a day, and clears them when what
/// they rest on changes).
pub(crate) type Kept = std::collections::HashMap<(i64, i64), Figure>;

/// Local day `day`'s usual up to the local clock time `clock`, of the home's
/// figures alone, as [`of_day`] gives it, the spans of the days it rests on
/// read once into `kept`: the Energy device's above usual (device.rs),
/// asked every 5 minutes. None while it is not known.
pub(crate) async fn of_day_kept(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    (day, clock, now): (i64, i64, i64),
    kept: &mut Kept,
) -> Result<Option<Figure>, ApiError> {
    let values = row_values(core, p);
    if values.is_empty() {
        return Ok(None);
    }
    let days: Vec<i64> = (1..=WEEKS).map(|k| day - 7 * k).collect();
    let data = with_data(core, tz, values, &days).await?;
    let (from, to) = (tz.at_day_time(day - 7 * WEEKS, 0), tz.at_day_time(day, 0));
    let home = p.home.clone();
    let changes = core.db.call(move |dbs| modes::read(dbs, &home, from, to)).await?;
    // As day_figures counts a day that has ended: its whole hours to the
    // hour that holds the moment, and that hour pro rata; the spans not
    // kept yet read at once.
    let mut each = Vec::new();
    for (d, has) in days.into_iter().zip(data) {
        let (midnight, until) = (tz.at_day_time(d, 0), moment(tz, d, Some(clock)));
        if !has || modes::away_share(&changes, midnight, until) >= AWAY {
            continue;
        }
        let first = first_hour(midnight);
        let hour = until - until.rem_euclid(HOUR);
        let share = (until - hour) as f64 / HOUR as f64;
        each.push([((first, hour), 1.0), ((hour, hour + HOUR), share)]);
    }
    let wanted = |(s, part): &((i64, i64), f64)| s.0 < s.1 && *part > 0.0;
    let mut unread: Vec<(i64, i64)> = each
        .iter()
        .flatten()
        .filter(|x| wanted(x) && !kept.contains_key(&x.0))
        .map(|x| x.0)
        .collect();
    unread.dedup();
    if !unread.is_empty() {
        for (s, f) in unread.iter().zip(span_figures(core, p, &unread, now).await?) {
            kept.insert(*s, figure_of(&f));
        }
    }
    let figures: Vec<DayFigures> = each
        .iter()
        .map(|spans| {
            let mut home = Figure::default();
            for (s, part) in spans.iter().filter(|x| wanted(x)) {
                home = home.plus(kept.get(s).copied().unwrap_or_default(), *part);
            }
            DayFigures {
                home,
                ..DayFigures::default()
            }
        })
        .collect();
    Ok(usual_of(&figures).map(|u| u.home))
}

/// While local day `day`'s usual is not known: the local day from which it
/// will be, counting `day` and the same weekday of each coming week as days
/// it will rest on beside `kept`: the second such day still within the
/// [`WEEKS`] weeks before, plus 7 days.
pub(crate) fn known_from(day: i64, kept: &[i64]) -> i64 {
    (1..=MIN_DAYS as i64)
        .map(|k| day + 7 * k)
        .find(|d| {
            let past = kept.iter().filter(|x| **x >= d - 7 * WEEKS).count();
            past + ((d - day) / 7) as usize >= MIN_DAYS
        })
        .unwrap_or(day + 7 * MIN_DAYS as i64)
}

/// A period's usual, for `p`: the sum of the usuals of its local days from
/// the one that holds `from` to the one that holds the end (`to` less a
/// moment) that have begun by `now`, today's up to now's clock time, at
/// most the first [`MAX_PERIOD_DAYS`]; none when any of them is not known
/// ([`total`]). A room's change against usual, the alert far above usual,
/// and the weekly line and the monthly letter (through [`of_period_with`])
/// read it.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn of_period(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    span: (i64, i64),
    now: i64,
) -> Result<Option<Usual>, ApiError> {
    of_period_with(core, p, tz, span, now, &mut Memo::default()).await
}

/// [`of_period`], reading through `memo` (one person's) what it read
/// before: the days of a period share most of the days their usuals rest
/// on, a closed day's figures read once.
pub(crate) async fn of_period_with(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    (from, to): (i64, i64),
    now: i64,
    memo: &mut Memo,
) -> Result<Option<Usual>, ApiError> {
    let today = tz.local_day(now);
    let (first, last) = (tz.local_day(from), tz.local_day(to - 1).min(today));
    let mut days = Vec::new();
    for d in (first..=last).take(MAX_PERIOD_DAYS) {
        let clock = (d == today).then(|| clock_of(tz, now));
        let Some(u) = of_day_with(core, p, tz, d, clock, now, memo).await?.usual else {
            return Ok(None);
        };
        days.push(u);
    }
    Ok(total(days))
}

/// The sum of days' usuals, none of none: the energy, the cost (not known
/// when a day with energy has no cost while another has one), each part's,
/// and the fewest days any of them rests on.
pub(crate) fn total(days: Vec<Usual>) -> Option<Usual> {
    let unknown = days.iter().any(|u| u.home.cost.is_none() && u.home.wh() > 0.0);
    let mut sum: Option<Usual> = None;
    for u in days {
        sum = Some(match sum {
            None => u,
            Some(mut s) => {
                s.home = s.home.plus(u.home, 1.0);
                s.days = s.days.min(u.days);
                for (id, (wh, cost)) in u.parts {
                    let e = s.parts.entry(id).or_insert((0.0, cost.map(|_| 0.0)));
                    e.0 += wh;
                    if let (Some(a), Some(b)) = (e.1.as_mut(), cost) {
                        *a += b;
                    }
                }
                s
            }
        });
    }
    if unknown && let Some(s) = sum.as_mut() {
        s.home.cost = None;
    }
    sum
}
