//! The usual's closed days kept in memory (architecture.md, "Energy"): for
//! each person, the days today's usual rests on (usual.rs), each with
//! whether it has data and what each of its hours adds to their figures
//! ([`DayHours`]), so that the usual of any clock time is the hours before
//! it plus the hour that holds it pro rata, with no read.
//!
//! A day's hours are its lean answer from the rows worked out once, from
//! its first hour to the next day's (energy.rs, `day_hours`), with what each
//! hour added in the order the answer adds it: each part's energy and cost
//! (and whether it counts at the top), the hour it first gave energy out or
//! had a part below it, and, with a grid or home part the person sees, the
//! home's use and cost by the balance. A span within the day is then summed
//! from them in that order and rounded as the answer rounds: the figures of
//! `GET /energy` for that span alone, to the last bit. The hour that holds
//! the clock time is worked out the same way; its home figures by the
//! balance, or by the parts it does not price, are its own.
//!
//! Never stale: a person's days go when what they rest on changes (the
//! hash of everything a span's figures take from the model, energy.rs
//! `usual_basis`: the parts and how they count, whom they are shown and
//! named to, the tariffs, the price devices, the balance's plan, the time
//! zone and the holidays), when a row is written into a day or the week
//! before it (whose battery levels it reads), when the rollup makes a day
//! (the next day's mix starts from it) or a day is marked to be made again
//! (rows brought in, a fix), and with a move-out. A day is kept only once it
//! is closed: ended, none of its values' rows waiting in the history, its
//! 5-minute rows read whole or not at all (they go after 10 days, and so
//! does its quarter-hour pricing). Holiday and Away are read each time.
//!
//! Small: at most [`MAX_PEOPLE`] people, each the six days of the usual
//! last asked; a day of thirty meters about 24 KB, so 140 KB a person.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use homesm_base::time::{DAY, HOUR};
use homesm_base::tz::TimeZone;

use super::usual::{self, DayFigures};
use super::{MAX_PARTS, SpanFigures, SpanPart, first_hour, round};
use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::history;

/// The most people whose days are kept, the least recently asked going.
pub const MAX_PEOPLE: usize = 8;

/// What each hour of a closed day adds to a person's figures of a span
/// within it (`GET /energy` for that span alone).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DayHours {
    /// Whether the energy is priced.
    pub(super) priced: bool,
    /// The answer's currency.
    pub(super) currency: Option<String>,
    /// With the home's figures by the balance: each hour's use and cost,
    /// in time order.
    pub(super) home: Option<Vec<(i64, f64, f64)>>,
    /// Each part shown to the person, in the answer's order.
    pub(super) parts: Vec<HourPart>,
}

/// A part's hours in [`DayHours`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HourPart {
    pub(super) device: String,
    pub(super) part: String,
    pub(super) counts: Option<(String, String)>,
    /// Whether it is named to the person (not in a room given to someone
    /// else).
    pub(super) named: bool,
    pub(super) estimated: bool,
    /// Each hour with energy: its start, energy and cost, and whether it
    /// counts at the top.
    pub(super) hours: Vec<(i64, f64, f64, bool)>,
    /// The first hour it gave energy out.
    pub(super) out_from: Option<i64>,
    /// The first hour a part shown below it had energy.
    pub(super) below_from: Option<i64>,
}

impl DayHours {
    /// The figures of the span from the day's first hour to `to`.
    pub(crate) fn upto(&self, to: i64) -> SpanFigures {
        self.figures((i64::MIN, to), true)
    }

    /// The home's figures of the hour that starts at `hour` alone, its
    /// parts left out.
    pub(crate) fn hour(&self, hour: i64) -> SpanFigures {
        self.figures((hour, hour + HOUR), false)
    }

    /// The span's figures, added and rounded as `answer_with` adds and
    /// rounds them: each sum from 0 in time order, then added to 0 as its
    /// month to the months.
    fn figures(&self, (from, to): (i64, i64), with_parts: bool) -> SpanFigures {
        let within = |t: i64| from <= t && t < to;
        let sums: Vec<(f64, f64)> = self
            .parts
            .iter()
            .map(|x| {
                let (mut wh, mut cost) = (0.0, 0.0);
                for &(_, e, c, _) in x.hours.iter().filter(|h| within(h.0)) {
                    wh += e;
                    cost += c;
                }
                (0.0 + wh, 0.0 + cost)
            })
            .collect();
        let (measured, estimated, cost) = match &self.home {
            Some(hours) => {
                let (mut used, mut cost) = (0.0, 0.0);
                for &(_, u, c) in hours.iter().filter(|h| within(h.0)) {
                    used += u;
                    cost += c;
                }
                (0.0 + used, 0.0, 0.0 + cost)
            }
            // The top level of the parts, each part's sum added in turn.
            None => {
                let mut total = [0.0; 3];
                for x in &self.parts {
                    let (mut month, mut any) = ([0.0; 3], false);
                    for &(_, e, c, _) in x.hours.iter().filter(|h| h.3 && within(h.0)) {
                        any = true;
                        let add = if x.estimated { [0.0, e, c] } else { [e, 0.0, c] };
                        for (a, b) in month.iter_mut().zip(add) {
                            *a += b;
                        }
                    }
                    if any {
                        for (a, b) in total.iter_mut().zip(month) {
                            *a += b;
                        }
                    }
                }
                (total[0], total[1], total[2])
            }
        };
        let mut listed: Vec<(f64, f64, &HourPart)> = Vec::new();
        if with_parts {
            for (x, &(wh, cost)) in self.parts.iter().zip(&sums) {
                let out = x.out_from.is_some_and(within);
                let below = x.below_from.is_some_and(within);
                if wh <= 0.0 && !out && !below {
                    continue;
                }
                listed.push((cost, wh, x));
            }
            listed.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)));
        }
        SpanFigures {
            measured_wh: round(measured, 1),
            estimated_wh: round(estimated, 1),
            energy_cost: self.priced.then(|| round(cost, 4)),
            currency: self.currency.clone(),
            parts: listed
                .into_iter()
                .filter(|x| x.2.named)
                .take(MAX_PARTS)
                .map(|(cost, wh, x)| SpanPart {
                    device: x.device.clone(),
                    part: x.part.clone(),
                    wh: round(wh, 1),
                    cost: self.priced.then(|| round(cost, 4)),
                    counts: x.counts.clone(),
                })
                .collect(),
        }
    }
}

/// Local day `day`'s figures from its midnight to the moment `until` (none:
/// the whole day) at `now`, from its hours, as `usual::day_figures` gives
/// them.
pub(crate) fn day_figures(h: &DayHours, tz: &TimeZone, day: i64, until: Option<i64>, now: i64) -> DayFigures {
    let (whole, cut) = usual::spans_of(tz, day, until, now);
    let whole = whole.map(|(_, to)| h.upto(to));
    let cut = cut.map(|(hour, share)| (h.hour(hour), share));
    usual::assemble(whole.as_ref(), cut.as_ref().map(|(f, share)| (f, *share)))
}

/// A closed day kept for a person.
#[derive(Debug, Clone)]
pub(crate) struct Day {
    /// Whether it has data (usual.rs, `with_data`).
    pub(crate) data: bool,
    /// Its hours; none without data.
    pub(crate) hours: Option<Arc<DayHours>>,
    /// Its first hour and the next day's.
    span: (i64, i64),
    /// Whether its 5-minute rows were read.
    five: bool,
}

/// One person's days.
#[derive(Debug, Default)]
struct Person {
    basis: u64,
    days: BTreeMap<i64, Day>,
    asked: u64,
}

/// Who the days are kept for: the home, the person and their rights.
type Key = (String, String, String);

/// Every person's kept days (in [`crate::history::History`], one per core).
#[derive(Debug, Default)]
pub(crate) struct Kept {
    people: HashMap<Key, Person>,
    /// Counts what took days away, so that a day worked out meanwhile is
    /// not kept.
    changes: u64,
    /// The end of the newest day kept or being worked out: a row written
    /// after it changes none.
    until: i64,
    asks: u64,
}

impl Kept {
    /// A row that starts at `start` was written: the days whose hours or
    /// week before hold it go.
    pub(crate) fn written(&mut self, start: i64) {
        if start >= self.until {
            return;
        }
        self.changes += 1;
        for p in self.people.values_mut() {
            p.days
                .retain(|_, d| !(d.span.0 - 7 * DAY <= start && start < d.span.1));
        }
    }

    /// The rollup made `home`'s days from local day `from` on.
    pub(crate) fn made(&mut self, home: &str, from: i64) {
        self.changes += 1;
        for (k, p) in &mut self.people {
            if k.0 == home {
                p.days.retain(|d, _| *d < from);
            }
        }
    }

    /// `home`'s rows were deleted (a move-out).
    pub(crate) fn forget_home(&mut self, home: &str) {
        self.changes += 1;
        self.people.retain(|k, _| k.0 != home);
    }

    /// The days kept of all people.
    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.people.values().map(|p| p.days.len()).sum()
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.people.clear();
    }
}

#[cfg(test)]
thread_local! {
    /// Whether the days are worked out each time, as before they were kept.
    static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The days worked out each time (`true`) or kept: a test's answer as it
/// was before they were kept, to compare.
#[cfg(test)]
pub(crate) fn off(yes: bool) {
    OFF.with(|x| x.set(yes));
}

/// The local days `days` of `p` at `now`: for each, whether it has data for
/// them (an hourly row of `values`, usual.rs `row_values`) and its hours;
/// kept days as kept, the others worked out at once and kept when closed.
/// `mark`: the home's day from which the rollup makes its days again, if
/// any. None for a home whose figures are not kept (energy.rs,
/// `usual_basis`).
pub(crate) async fn days(
    core: &Arc<Core>,
    p: &Principal,
    tz: &TimeZone,
    (values, mark): (&[i64], Option<i64>),
    days: &[i64],
    now: i64,
) -> Result<Option<Vec<Day>>, ApiError> {
    #[cfg(test)]
    if OFF.with(std::cell::Cell::get) {
        return Ok(None);
    }
    let (Some(&lo), Some(&hi)) = (days.iter().min(), days.iter().max()) else {
        return Ok(Some(Vec::new()));
    };
    let Some((basis, read)) = super::usual_basis(core, p, (lo, hi)) else {
        return Ok(None);
    };
    let key: Key = (
        p.home.clone(),
        p.person.clone(),
        serde_json::to_string(&p.rights).unwrap_or_default(),
    );
    let spans: Vec<(i64, i64)> = days
        .iter()
        .map(|d| {
            (
                first_hour(tz.at_day_time(*d, 0)),
                first_hour(tz.at_day_time(*d + 1, 0)),
            )
        })
        .collect();
    let kept_from = history::five_min_kept_from(now);
    let mut out: Vec<Option<Day>> = vec![None; days.len()];
    let (steady, changes) = {
        let mut h = lock(&core.history);
        let open = super::days::oldest_waiting(&h, &read, now)
            .into_iter()
            .chain(read.iter().filter_map(|v| h.open_hour(*v)))
            .min();
        // Closed: ended, nothing of it waiting, not being made again, its
        // 5-minute rows read whole or not at all.
        let steady: Vec<bool> = days
            .iter()
            .zip(&spans)
            .map(|(d, &(a, b))| {
                b <= now
                    && open.is_none_or(|t| b <= t)
                    && mark.is_none_or(|m| *d < m)
                    && (kept_from <= a || kept_from >= b)
            })
            .collect();
        let k = &mut h.usual_days;
        k.asks += 1;
        let asks = k.asks;
        let person = k.people.entry(key.clone()).or_default();
        if person.basis != basis {
            person.days.clear();
            person.basis = basis;
        }
        person.asked = asks;
        for (i, d) in days.iter().enumerate() {
            if let Some(x) = person
                .days
                .get(d)
                .filter(|x| steady[i] && x.five == (kept_from <= x.span.0))
            {
                out[i] = Some(x.clone());
            }
        }
        k.until = k.until.max(spans.iter().map(|s| s.1).max().unwrap_or(i64::MIN));
        (steady, k.changes)
    };
    let missing: Vec<usize> = (0..days.len()).filter(|i| out[*i].is_none()).collect();
    if !missing.is_empty() {
        let unread: Vec<i64> = missing.iter().map(|&i| days[i]).collect();
        let data = usual::with_data(core, tz, values.to_vec(), &unread).await?;
        let with: Vec<usize> = missing.iter().zip(&data).filter(|x| *x.1).map(|x| *x.0).collect();
        let worked = match with.is_empty() {
            true => Some(Vec::new()),
            false => {
                super::day_hours(core, p, &with.iter().map(|&i| spans[i]).collect::<Vec<_>>(), now).await?
            }
        };
        let Some(worked) = worked else {
            return Ok(None);
        };
        let mut worked = with.into_iter().zip(worked).collect::<HashMap<usize, _>>();
        for (&i, has) in missing.iter().zip(data) {
            out[i] = Some(Day {
                data: has,
                hours: worked.remove(&i).map(Arc::new),
                span: spans[i],
                five: kept_from <= spans[i].0,
            });
        }
        let mut h = lock(&core.history);
        let k = &mut h.usual_days;
        // Nothing took days away meanwhile: what was worked out holds.
        if k.changes == changes
            && let Some(person) = k.people.get_mut(&key)
            && person.basis == basis
        {
            for &i in &missing {
                if let (true, Some(d)) = (steady[i], out[i].clone()) {
                    person.days.insert(days[i], d);
                }
            }
        }
    }
    {
        let mut h = lock(&core.history);
        let k = &mut h.usual_days;
        // Only the days of the usual last asked.
        if let Some(person) = k.people.get_mut(&key) {
            person.days.retain(|d, _| days.contains(d));
        }
        while k.people.len() > MAX_PEOPLE {
            let Some(oldest) = k
                .people
                .iter()
                .min_by_key(|(_, p)| p.asked)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            k.people.remove(&oldest);
        }
    }
    Ok(Some(out.into_iter().flatten().collect()))
}
