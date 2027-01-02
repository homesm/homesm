//! The running day's closed hours kept in memory (architecture.md,
//! "Energy"): what each value's 5-minute rows of an hour fold to, for the
//! quarter-hour pricing (quarters.rs) and the balance's 5-minute steps
//! (balance.rs), so that an answer that holds the running day reads from
//! `stat_5min` only the hours that closed since the last one, and the hour
//! that runs.
//!
//! An hour is closed for a value when it ended and none of its 5-minute
//! rows waits in the history (not written yet, or being written). A fold
//! is a function of the hour's stored rows alone, never of tariffs, roles,
//! estimates, who asks or the time zone: those apply to the folds as they
//! apply to rows read, each answer anew, so none of them changes what is
//! kept. What is kept goes when its rows do: a 5-minute or hourly row
//! written into a held hour (a row written late, a gap's share spread
//! back) takes that hour and the ones after it away
//! ([`crate::history::History`] tells [`Memo::written`] of every row it
//! wrote), and a move-out's rows deleted take its values' away.
//!
//! Small: per value and kind, one run of whole hours that reaches the
//! value's newest closed hour (the run of an answer that holds now, from
//! its first hour), at most [`MAX_HOURS`] of them; an hour of a meter is
//! four numbers, of a price or share device four, of a balance part's way
//! twelve 5-minute steps. Thirty meters hold about 24 KB at the day's end.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use homesm_base::time::HOUR;

use super::balance::STEPS_PER_HOUR;
use crate::core::lock;
use crate::history::History;

/// The most hours a value's kind holds: a day and two hours, so that the
/// running day's are all there in a time zone whose day is 25 hours long.
pub(crate) const MAX_HOURS: usize = 26;

/// What an hour's 5-minute rows are folded for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// A meter's quarter hours' energy (quarters.rs, `quarter_energy`).
    Energy,
    /// A price or share device's quarter hours' means (`quarter_means`).
    Means,
    /// A balance part's one way's 5-minute steps (balance.rs).
    Steps,
}

/// One hour of a value's 5-minute rows, folded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Fold {
    /// Nothing of the kind in the hour.
    None,
    Energy([f64; 4]),
    Means([Option<f64>; 4]),
    Steps(Steps),
}

/// One way's 5-minute steps of an hour as the balance puts its rows: each
/// step's energy, the steps with a row, and those whose row was read.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Steps {
    pub wh: [f32; STEPS_PER_HOUR],
    pub rows: u16,
    pub read: u16,
}

impl Steps {
    /// A 5-minute row into its step, as the balance puts it
    /// (balance.rs, `HourSteps::put`).
    pub(crate) fn put(&mut self, r: &crate::history::StatRow) {
        let i = usize::try_from(r.start.rem_euclid(HOUR) / super::balance::STEP).unwrap_or(STEPS_PER_HOUR);
        if let Some(v) = self.wh.get_mut(i) {
            *v = r.sum.unwrap_or(0.0).max(0.0) as f32;
            self.rows |= 1 << i;
            if r.n.is_some_and(|n| n >= 1) {
                self.read |= 1 << i;
            } else {
                self.read &= !(1 << i);
            }
        }
    }
}

/// A value's held hours of one kind: from `from`, one fold per hour.
#[derive(Debug, Default)]
struct Held {
    from: i64,
    hours: Vec<Fold>,
}

impl Held {
    fn to(&self) -> i64 {
        self.from + self.hours.len() as i64 * HOUR
    }
}

/// The folds kept, by value and kind (in [`History`], one per core).
#[derive(Debug, Default)]
pub(crate) struct Memo {
    held: HashMap<(i64, Kind), Held>,
}

impl Memo {
    /// A row of `value` that starts at `start` was written: its hour and
    /// the hours after it are no longer held.
    pub(crate) fn written(&mut self, value: i64, start: i64) {
        let hour = start - start.rem_euclid(HOUR);
        for kind in [Kind::Energy, Kind::Means, Kind::Steps] {
            let Some(h) = self.held.get_mut(&(value, kind)) else {
                continue;
            };
            if hour < h.to() {
                let keep = usize::try_from((hour - h.from) / HOUR).unwrap_or(0);
                h.hours.truncate(keep);
                if h.hours.is_empty() {
                    self.held.remove(&(value, kind));
                }
            }
        }
    }

    /// The rows of the values `gone` takes were deleted: nothing of them
    /// is held.
    pub(crate) fn forget(&mut self, gone: impl Fn(i64) -> bool) {
        self.held.retain(|(v, _), _| !gone(*v));
    }

    /// Of `value`'s held hours of `kind`, those from `a` to before `b`:
    /// the first hour after them and their folds; `a` and none when `a` is
    /// not held.
    fn take(&self, value: i64, kind: Kind, a: i64, b: i64) -> (i64, Vec<(i64, Fold)>) {
        let Some(h) = self.held.get(&(value, kind)) else {
            return (a, Vec::new());
        };
        if a < h.from || a >= h.to() {
            return (a, Vec::new());
        }
        let end = b.min(h.to());
        let first = usize::try_from((a - h.from) / HOUR).unwrap_or(0);
        let n = usize::try_from((end - a) / HOUR).unwrap_or(0);
        let list = h.hours[first..first + n]
            .iter()
            .enumerate()
            .map(|(i, f)| (a + i as i64 * HOUR, *f))
            .collect();
        (end, list)
    }

    /// Keeps `value`'s closed hours of `kind` from `a` to before `b`, read
    /// whole (`read`, by hour; an hour missing holds nothing): after the
    /// hours held when they follow them, else in their place when they
    /// begin a run; at most the newest [`MAX_HOURS`].
    fn keep(
        &mut self,
        value: i64,
        kind: Kind,
        (a, b): (i64, i64),
        run_from: i64,
        read: &BTreeMap<i64, Fold>,
    ) {
        if a >= b {
            return;
        }
        let folds = (0..(b - a) / HOUR).map(|i| read.get(&(a + i * HOUR)).copied().unwrap_or(Fold::None));
        let h = self.held.entry((value, kind)).or_default();
        if h.hours.is_empty() || h.to() != a {
            if a != run_from {
                // Neither after the hours held nor a run's first: left out.
                if h.hours.is_empty() {
                    self.held.remove(&(value, kind));
                }
                return;
            }
            h.from = a;
            h.hours.clear();
        }
        h.hours.extend(folds);
        if h.hours.len() > MAX_HOURS {
            let drop = h.hours.len() - MAX_HOURS;
            h.hours.drain(..drop);
            h.from += drop as i64 * HOUR;
        }
    }

    #[cfg(test)]
    pub(crate) fn held_hours(&self, value: i64, kind: Kind) -> usize {
        self.held.get(&(value, kind)).map_or(0, |h| h.hours.len())
    }

    /// The end of `value`'s held hours of `kind`.
    #[cfg(test)]
    pub(crate) fn held_until(&self, value: i64, kind: Kind) -> Option<i64> {
        self.held.get(&(value, kind)).map(Held::to)
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.held.clear();
    }
}

/// The folds of `kind` of `value`'s hours in `runs` (whole hours, oldest
/// first), by hour, an hour without any left out: its closed ones at `now`
/// held from `history`'s [`Memo`], the others by `read` (the runs of hours
/// it is given, from the stored rows and what is not written yet);
/// `waiting`, the starts of its 5-minute rows not written yet. The closed
/// hours read of a run that reaches the hour that runs are kept for the
/// next answer. Runs not of whole hours are read whole and kept not.
pub(crate) fn folds(
    history: &Mutex<History>,
    (value, kind): (i64, Kind),
    runs: &[(i64, i64)],
    (now, waiting): (i64, impl IntoIterator<Item = i64>),
    read: impl FnOnce(&[(i64, i64)]) -> Result<BTreeMap<i64, Fold>, String>,
) -> Result<BTreeMap<i64, Fold>, String> {
    let whole = |t: i64| t.rem_euclid(HOUR) == 0;
    if runs.iter().any(|&(a, b)| !whole(a) || !whole(b)) {
        return read(runs);
    }
    let running = now - now.rem_euclid(HOUR);
    let closed = closed_before(now, waiting);
    let mut out = BTreeMap::new();
    // Each run: from its first hour to `m` held, from `m` on read.
    let mut rest = Vec::with_capacity(runs.len());
    {
        let h = lock(history);
        for &(a, b) in runs {
            let (m, list) = h.closed.take(value, kind, a, b.min(closed));
            out.extend(list.into_iter().filter(|(_, f)| *f != Fold::None));
            rest.push((a, m, b));
        }
    }
    let to_read: Vec<(i64, i64)> = rest.iter().filter(|x| x.1 < x.2).map(|x| (x.1, x.2)).collect();
    if to_read.is_empty() {
        return Ok(out);
    }
    let read = read(&to_read)?;
    {
        let mut h = lock(history);
        for &(a, m, b) in &rest {
            if b >= running && m < closed {
                h.closed.keep(value, kind, (m, closed), a, &read);
            }
        }
    }
    out.extend(read.into_iter().filter(|(_, f)| *f != Fold::None));
    Ok(out)
}

/// The first hour of a value not closed at `now`: the hour that runs, or an
/// earlier one a row of which waits in the history (`waiting`, the starts
/// of its 5-minute rows not written yet).
fn closed_before(now: i64, waiting: impl IntoIterator<Item = i64>) -> i64 {
    let running = now - now.rem_euclid(HOUR);
    waiting
        .into_iter()
        .map(|t| t - t.rem_euclid(HOUR))
        .fold(running, i64::min)
}
