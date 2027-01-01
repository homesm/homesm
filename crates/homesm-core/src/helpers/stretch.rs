//! Helpers worked out over a stretch of the past (docs/contracts/api.md,
//! "Helpers over a stretch of time"):
//!
//! - **Time in a state** (`state_time`): how long one value was in one of
//!   some states over the stretch, the share of the stretch that is, and
//!   how many times it came into them.
//! - **Statistics** (`statistics`): a figure of one number's readings over
//!   the stretch (mean, median, lowest, highest, spread, change), by the
//!   same arithmetic as the rules' `history` expressions (`Stat::figure`).
//!
//! A stretch is this hour, today, this week, this month or this year in the
//! home's time zone (`period`), or the last so long (`duration`, a minute
//! to 31 days). What a helper needs of its stretch is read once from the
//! history files when it starts or its settings change, then kept in
//! memory from the readings that arrive, within a bound: nothing is read
//! again. Its value is worked out again when its input changes, at the
//! exact moments the stretch moves past what it holds, at the start of a
//! period, and, while time in a state grows, at each minute.

use std::collections::VecDeque;

use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::{DAY, MINUTE, parse_duration};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_rules::Stat;

use super::Settings;
use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::model::ValueNames;

/// The longest stretch that looks back (`duration`).
pub const MAX_LAST_MS: i64 = 31 * DAY;
/// The shortest.
const MIN_LAST_MS: i64 = MINUTE;
/// Readings kept for a statistics helper; beyond it every other one goes,
/// and from then on readings closer together than twice the gap before
/// replace the last one kept.
pub const MAX_POINTS: usize = 4096;
/// Stretches of time in a state kept for one helper; beyond it the two
/// oldest are kept as one, with their time and their count.
pub const MAX_SEGMENTS: usize = 2048;
/// Stored changes read at start for one helper.
const MAX_READ: usize = 20_000;
/// The states one helper counts.
pub const MAX_STATES: usize = 10;

/// What a helper looks back over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stretch {
    /// This hour, today, this week (from Monday), this month or this year.
    Period(&'static str),
    /// The last so many milliseconds.
    Last(i64),
}

impl Stretch {
    /// The stretch of a helper's settings: exactly one of `period` and
    /// `duration`.
    pub fn of(s: &Settings) -> Result<Stretch, ApiError> {
        match (s.period.as_deref(), s.duration.as_deref()) {
            (Some(p), None) => {
                let p = ["hour", "day", "week", "month", "year"]
                    .into_iter()
                    .find(|x| *x == p)
                    .ok_or_else(|| ApiError::invalid("/period", "hour, day, week, month or year"))?;
                Ok(Stretch::Period(p))
            }
            (None, Some(d)) => {
                let ms = parse_duration(d)
                    .ok_or_else(|| ApiError::invalid("/duration", "a duration such as PT24H"))?;
                if !(MIN_LAST_MS..=MAX_LAST_MS).contains(&ms) {
                    return Err(ApiError::invalid("/duration", "between a minute and 31 days"));
                }
                Ok(Stretch::Last(ms))
            }
            _ => Err(ApiError::invalid(
                "/period",
                "a period (today, this week …) or a duration to look back over, one of them",
            )),
        }
    }

    /// Where the stretch that ends at `now` begins.
    pub fn start(&self, tz: &TimeZone, now: i64) -> i64 {
        match self {
            Stretch::Period(p) => super::period_start(tz, p, now),
            Stretch::Last(ms) => now - ms,
        }
    }
}

// ------------------------------------------------------------------ time in a state

/// A stretch of time the value was in the state; two or more of them kept
/// as one when there were too many (`on` is then less than its length).
#[derive(Debug, Clone, PartialEq)]
struct Segment {
    start: i64,
    end: i64,
    on: i64,
    entries: u32,
}

impl Segment {
    /// Its time in the state and its entries from `from` on, a part of a
    /// segment that `from` cuts counted in proportion.
    fn from(&self, from: i64) -> (i64, f64) {
        if from <= self.start {
            return (self.on, f64::from(self.entries));
        }
        if from >= self.end {
            return (0, 0.0);
        }
        let len = (self.end - self.start).max(1);
        let part = (self.end - from) as f64 / len as f64;
        if self.entries == 1 && self.on == len {
            // One plain stretch: the time from `from`; it came in before.
            return (self.end - from, 0.0);
        }
        (
            (self.on as f64 * part).round() as i64,
            f64::from(self.entries) * part,
        )
    }
}

/// Time in a state, kept from the value's changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StateTime {
    segments: VecDeque<Segment>,
    /// Since when the value is in the state, while it is.
    open: Option<i64>,
}

impl StateTime {
    /// The value is (or is not) in the state from `t` on.
    pub fn observe(&mut self, t: i64, in_state: bool) {
        match (self.open, in_state) {
            (None, true) => self.open = Some(t),
            (Some(s), false) => {
                self.open = None;
                // A moment in the state counts too, though no time.
                if t >= s {
                    self.segments.push_back(Segment {
                        start: s,
                        end: t,
                        on: t - s,
                        entries: 1,
                    });
                }
                while self.segments.len() > MAX_SEGMENTS {
                    let (Some(a), Some(b)) = (self.segments.pop_front(), self.segments.pop_front()) else {
                        break;
                    };
                    self.segments.push_front(Segment {
                        start: a.start,
                        end: b.end,
                        on: a.on + b.on,
                        entries: a.entries + b.entries,
                    });
                }
            }
            _ => {}
        }
    }

    /// Forgets what ended before `from`.
    pub fn forget_before(&mut self, from: i64) {
        while self.segments.front().is_some_and(|s| s.end <= from) {
            self.segments.pop_front();
        }
    }

    /// The time in the state from `from` to `now`, in milliseconds, and how
    /// many times it came into it in that time.
    pub fn figure(&self, from: i64, now: i64) -> (i64, u32) {
        let mut on = 0;
        let mut entries = 0.0;
        for s in &self.segments {
            let (o, e) = s.from(from);
            on += o;
            entries += e;
        }
        if let Some(s) = self.open
            && s <= now
        {
            on += now - s.max(from);
            if s >= from {
                entries += 1.0;
            }
        }
        (on.max(0), entries.round() as u32)
    }

    pub fn is_on(&self) -> bool {
        self.open.is_some()
    }

    /// The next moment after `now` at which the figure changes by itself:
    /// the next minute while in the state; for a stretch that looks back
    /// `len`, the moment its start passes the start or the end of what it
    /// holds.
    pub fn next(&self, now: i64, len: Option<i64>) -> Option<i64> {
        let mut next: Option<i64> = None;
        let mut at = |t: i64| {
            if t > now {
                next = Some(next.map_or(t, |n| n.min(t)));
            }
        };
        if self.open.is_some() {
            at(now - now.rem_euclid(MINUTE) + MINUTE);
        }
        if let Some(len) = len {
            if let Some(s) = self.segments.front() {
                at(s.start + len);
                at(s.end + len);
            }
            if let Some(s) = self.open {
                at(s + len);
            }
        }
        next
    }
}

/// Whether a reading is one of the states a helper counts: `true` or
/// `false` for a boolean, an option's id for a choice. A value with no
/// reading is in none of them.
pub fn in_states(states: &[String], data: &Data, quality: Quality) -> bool {
    if matches!(quality, Quality::Unknown | Quality::Unavailable) {
        return false;
    }
    match data {
        Data::Bool(b) => states.iter().any(|s| s == if *b { "true" } else { "false" }),
        Data::Text(t) => states.iter().any(|s| s == t),
        _ => false,
    }
}

/// The states a helper counts, as history keeps them: a boolean as 0 and
/// 1, an option as its place in the part's list.
pub fn state_codes(states: &[String], kind: ValueType, options: &[String]) -> Vec<i64> {
    match kind {
        ValueType::Boolean => states
            .iter()
            .filter_map(|s| match s.as_str() {
                "true" => Some(1),
                "false" => Some(0),
                _ => None,
            })
            .collect(),
        _ => states
            .iter()
            .filter_map(|s| options.iter().position(|o| o == s).map(|i| i as i64))
            .collect(),
    }
}

/// Checks the states a helper counts against its input's type and options.
pub fn check_states(states: &[String], kind: ValueType, options: &[String]) -> Result<(), ApiError> {
    if states.is_empty() || states.len() > MAX_STATES {
        return Err(ApiError::invalid("/states", "1 to 10 states"));
    }
    for (i, s) in states.iter().enumerate() {
        let fits = match kind {
            ValueType::Boolean => s == "true" || s == "false",
            ValueType::Enum => options.iter().any(|o| o == s),
            _ => false,
        };
        if !fits {
            let msg = match kind {
                ValueType::Boolean => "true or false".to_owned(),
                _ => format!("one of {}", options.join(", ")),
            };
            return Err(ApiError::invalid(format!("/states/{i}"), msg));
        }
    }
    Ok(())
}

/// A state time's tracker from the stored changes of its input: the last
/// one before `from`, then those after it, then those not yet written.
pub fn state_time_from(
    codes: &[i64],
    before: Option<(i64, i64)>,
    changes: &[(i64, i64)],
    from: i64,
) -> StateTime {
    let mut st = StateTime::default();
    // In the state when the stretch began: from just before it, so that it
    // is not counted as coming into it.
    if let Some((_, state)) = before {
        st.observe(from - 1, codes.contains(&state));
    }
    for (t, state) in changes {
        st.observe((*t).max(from), codes.contains(state));
    }
    st
}

// ------------------------------------------------------------------ statistics

/// Readings of one number over a stretch, oldest first, within a bound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Points {
    points: VecDeque<(i64, f64)>,
    /// Readings closer together than this replace the last one kept.
    gap: i64,
    /// A number history stores thinned (history/thin.rs): its live readings
    /// are kept as history keeps them, for good when this long has passed
    /// since the last kept for good, or when it moved by 5 % of it and by no
    /// less than `step`; one that moved less is the newest, in the place of
    /// the newest before it that moved less (`held`).
    spacing: i64,
    step: f64,
    held: bool,
}

impl Points {
    pub fn add(&mut self, t: i64, v: f64) {
        if let Some(last) = self.points.back_mut() {
            if t < last.0 {
                return;
            }
            if t == last.0 || (self.gap > 0 && t - last.0 < self.gap) {
                *last = (t, v);
                return;
            }
        }
        if self.spacing > 0 {
            let n = self.points.len();
            let kept = if self.held {
                n.checked_sub(2)
            } else {
                n.checked_sub(1)
            };
            let due = kept.map(|i| self.points[i]).is_none_or(|(kt, kv)| {
                t - kt >= self.spacing
                    || (v - kv).abs() >= (crate::history::thin::THIN_SHARE * kv.abs()).max(self.step)
            });
            if self.held {
                self.points.pop_back();
            }
            self.held = !due;
        }
        self.points.push_back((t, v));
        if self.points.len() > MAX_POINTS {
            // Every other reading goes, and from now on they come half as often.
            let kept: VecDeque<(i64, f64)> = self.points.iter().copied().step_by(2).collect();
            let span = kept.back().map(|b| b.0).unwrap_or(t) - kept.front().map(|f| f.0).unwrap_or(t);
            self.gap = (span / kept.len().max(1) as i64).max(self.gap * 2).max(1);
            self.points = kept;
            self.held = false;
        }
    }

    pub fn forget_before(&mut self, from: i64) {
        while self.points.front().is_some_and(|p| p.0 < from) {
            self.points.pop_front();
        }
    }

    pub fn figure(&self, stat: Stat) -> Option<f64> {
        let nums: Vec<f64> = self.points.iter().map(|p| p.1).collect();
        stat.figure(&nums)
    }

    /// When the oldest reading leaves a stretch of `len`.
    pub fn next(&self, now: i64, len: Option<i64>) -> Option<i64> {
        let first = self.points.front()?.0 + len?;
        (first > now).then_some(first).or(Some(now + 1))
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

/// The points of a statistics helper's input: a number history stores
/// thinned (one with statistics, or that changes periodically:
/// history/thin.rs) keeps its live readings as history keeps them, every
/// 10 s or at a move of 5 % and its smallest step (by its decimals), so a
/// figure weighs the two alike and keeps a short spike.
pub fn points_for(def: Option<&homesm_base::catalogue::ValueDef>) -> Points {
    let thinned = def.is_some_and(|d| d.statistics.is_some() || d.changes == "periodic");
    let step = def
        .and_then(|d| d.decimals)
        .map_or(0.0, |d| 10f64.powi(-(d.min(9) as i32)));
    Points {
        spacing: if thinned { crate::history::thin::THIN_MS } else { 0 },
        step,
        ..Points::default()
    }
}

/// The statistic a helper's settings name.
pub fn statistic(s: &Settings) -> Result<Stat, ApiError> {
    Ok(match s.statistic.as_deref() {
        Some("mean") => Stat::Mean,
        Some("median") => Stat::Median,
        Some("min") => Stat::Min,
        Some("max") => Stat::Max,
        Some("spread") => Stat::Spread,
        Some("change") => Stat::Change,
        _ => {
            return Err(ApiError::invalid(
                "/statistic",
                "mean, median, min, max, spread or change",
            ));
        }
    })
}

// ------------------------------------------------------------------ in the core

/// What the core keeps for one helper over a stretch.
#[derive(Debug, Clone, PartialEq)]
pub enum Tracker {
    State(StateTime),
    Stats(Points),
}

fn value_id(core: &Core, key: &ValueNames) -> Option<i64> {
    lock(&core.model).value_ids.get(key).copied()
}

/// The tracker of a helper, from its input's history: read once.
pub fn load(core: &Core, id: &str, s: &Settings) -> Option<Tracker> {
    let input = s.inputs.as_ref()?.first()?;
    let key = input.key();
    let stretch = Stretch::of(s).ok()?;
    let now = homesm_base::time::now_ms();
    let from = stretch.start(&core.device_time_zone(id), now);
    let vid = value_id(core, &key);
    match s.kind.as_str() {
        "state_time" => {
            let (kind, options) = input_type(core, &key)?;
            let codes = state_codes(s.states.as_deref().unwrap_or(&[]), kind, &options);
            let (before, mut changes) = match vid {
                Some(v) => {
                    let known = crate::history::known_report(&lock(&core.model), &key, true);
                    // What is not written yet first, then the files: a
                    // batch being written is in one of them at least.
                    let held = lock(&core.history).unwritten_states(v, from, now);
                    let (before, mut read) =
                        crate::history::read_states_direct(&core.cfg.data_dir, v, from, now, MAX_READ, known);
                    read.extend(held);
                    (before, read)
                }
                None => (None, Vec::new()),
            };
            if vid.is_some() {
                changes.sort_by_key(|x| x.0);
                changes.dedup();
            }
            Some(Tracker::State(state_time_from(&codes, before, &changes, from)))
        }
        "statistics" => {
            let def = Catalogue::get()
                .capability(&key.2)
                .and_then(|c| c.value(&key.3))
                .cloned();
            let mut points = points_for(def.as_ref());
            if let Some(v) = vid {
                let held = lock(&core.history).unwritten_numbers(v, from, now);
                let mut read =
                    crate::history::read_numbers_direct(&core.cfg.data_dir, v, from, now, MAX_READ);
                read.extend(held);
                read.sort_by_key(|x| x.0);
                read.dedup_by_key(|x| x.0);
                for (t, x) in read {
                    if let Some(x) = x {
                        points.add(t, x);
                    }
                }
            }
            Some(Tracker::Stats(points))
        }
        _ => None,
    }
}

/// The type of a value and its options (the part's own where it lists
/// them).
pub fn input_type(core: &Core, key: &ValueNames) -> Option<(ValueType, Vec<String>)> {
    let def = Catalogue::get().capability(&key.2)?.value(&key.3)?.clone();
    let options = lock(&core.model)
        .devices
        .get(&key.0)
        .and_then(|d| d.part_capability(&key.1, &key.2))
        .and_then(|pc| pc.limits.get(&key.3))
        .and_then(|l| l.options.clone())
        .unwrap_or_else(|| def.options.clone());
    Some((def.kind, options))
}

/// A helper's figures now, worked out from its tracker after its input's
/// current reading; and when it changes next by itself.
pub fn work_out(
    core: &Core,
    id: &str,
    s: &Settings,
    tracker: &mut Tracker,
    now: i64,
) -> (Vec<(String, String, Data)>, Option<i64>) {
    let Some(input) = s.inputs.as_ref().and_then(|i| i.first()) else {
        return (Vec::new(), None);
    };
    let Ok(stretch) = Stretch::of(s) else {
        return (Vec::new(), None);
    };
    let tz = core.device_time_zone(id);
    let from = stretch.start(&tz, now);
    let len = match stretch {
        Stretch::Last(ms) => Some(ms),
        Stretch::Period(_) => None,
    };
    let period_next = match stretch {
        Stretch::Period(p) => Some(super::period_next(&tz, p, now)),
        Stretch::Last(_) => None,
    };
    let current = lock(&core.model).values.get(&input.key()).cloned();
    let soonest = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    match tracker {
        Tracker::State(st) => {
            if let Some(v) = &current {
                let on = in_states(s.states.as_deref().unwrap_or(&[]), &v.data, v.quality);
                st.observe(v.since.max(from - 1).min(now), on);
            }
            st.forget_before(from);
            let (on, count) = st.figure(from, now);
            let whole = (now - from).max(1);
            let share = ((on as f64 / whole as f64) * 1000.0).round() / 10.0;
            let out = vec![
                (
                    "state_time".into(),
                    "time".into(),
                    Data::Number((on / 1000) as f64),
                ),
                (
                    "state_time".into(),
                    "share".into(),
                    Data::Number(share.min(100.0)),
                ),
                (
                    "state_time".into(),
                    "count".into(),
                    Data::Number(f64::from(count)),
                ),
            ];
            (out, soonest(st.next(now, len), period_next))
        }
        Tracker::Stats(points) => {
            if let Some(v) = &current
                && matches!(v.quality, Quality::Fresh | Quality::Stale)
                && let Some(x) = v.data.as_f64()
            {
                points.add(v.at, x);
            }
            points.forget_before(from);
            let data = statistic(s)
                .ok()
                .and_then(|stat| points.figure(stat))
                .map(|x| Data::Number((x * 1000.0).round() / 1000.0))
                .unwrap_or(Data::Null);
            let out = vec![(input.capability.clone(), input.value.clone(), data)];
            (out, soonest(points.next(now, len), period_next))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: i64 = MINUTE;

    #[test]
    fn time_in_a_state_counts_what_lies_in_the_stretch() {
        let mut st = StateTime::default();
        st.observe(10 * M, true);
        st.observe(20 * M, false);
        st.observe(30 * M, true);
        st.observe(35 * M, false);
        // From 0: 10 + 5 minutes, two times.
        assert_eq!(st.figure(0, 60 * M), (15 * M, 2));
        // From 15: half of the first (it came in before), all of the second.
        assert_eq!(st.figure(15 * M, 60 * M), (10 * M, 1));
        // In the state now: the time grows to `now`.
        st.observe(50 * M, true);
        assert_eq!(st.figure(0, 55 * M), (20 * M, 3));
        assert!(st.is_on());
        // While on, the next minute; the stretch of an hour passes 10 min at 70.
        assert_eq!(st.next(55 * M + 1, Some(60 * M)), Some(56 * M));
        assert_eq!(st.next(55 * M, None), Some(56 * M));
        st.forget_before(25 * M);
        assert_eq!(st.figure(25 * M, 55 * M), (10 * M, 2));
    }

    /// A number history stores thinned (a power, with statistics) keeps its
    /// live readings at the same 10-second spacing as its stored ones, so a
    /// figure weighs them alike: a reading a second for a minute keeps one
    /// in about 10 s; a value of no catalogue's keeps every one.
    #[test]
    fn a_thinned_value_s_live_readings_keep_the_stored_spacing() {
        let def = Catalogue::get()
            .capability("power_measurement")
            .and_then(|c| c.value("power"))
            .cloned()
            .unwrap();
        let mut p = points_for(Some(&def));
        let mut every = points_for(None);
        for s in 0..60 {
            p.add(s * 1000, 1000.0 + s as f64);
            every.add(s * 1000, 1000.0 + s as f64);
        }
        assert!((6..=8).contains(&p.len()), "{}", p.len());
        assert_eq!(every.len(), 60);
    }

    /// A spike of 5 seconds in a thinned value's live readings is kept, as
    /// history keeps it by its 5 % rule: `max` and `min` see it.
    #[test]
    fn a_short_spike_of_a_thinned_value_is_kept() {
        let def = Catalogue::get()
            .capability("power_measurement")
            .and_then(|c| c.value("power"))
            .cloned()
            .unwrap();
        let mut p = points_for(Some(&def));
        for s in 0..60 {
            let w = match s {
                20..25 => 300.0,
                40..45 => 20.0,
                _ => 100.0 + (s % 2) as f64,
            };
            p.add(s * 1000, w);
        }
        assert_eq!(p.figure(Stat::Max), Some(300.0));
        assert_eq!(p.figure(Stat::Min), Some(20.0));
        assert!(p.len() <= 20, "{}", p.len());
    }

    #[test]
    fn too_many_stretches_are_kept_as_one() {
        let mut st = StateTime::default();
        for i in 0..(MAX_SEGMENTS as i64 + 10) {
            st.observe(i * 2 * M, true);
            st.observe(i * 2 * M + M, false);
        }
        assert!(st.segments.len() <= MAX_SEGMENTS);
        let n = MAX_SEGMENTS as i64 + 10;
        assert_eq!(st.figure(0, n * 2 * M), (n * M, n as u32));
    }

    #[test]
    fn states_from_history() {
        let codes = state_codes(&["true".into()], ValueType::Boolean, &[]);
        assert_eq!(codes, vec![1]);
        let opts: Vec<String> = ["off", "heat", "cool"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            state_codes(&["cool".into(), "heat".into()], ValueType::Enum, &opts),
            vec![2, 1]
        );
        // On from before the stretch, off at 10, on at 20.
        let st = state_time_from(&[1], Some((-5 * M, 1)), &[(10 * M, 0), (20 * M, 1)], 0);
        assert_eq!(st.figure(0, 30 * M), (20 * M, 1));
        assert!(check_states(&["maybe".into()], ValueType::Boolean, &[]).is_err());
        assert!(check_states(&["heat".into()], ValueType::Enum, &opts).is_ok());
        assert!(check_states(&[], ValueType::Enum, &opts).is_err());
        assert!(in_states(&["true".into()], &Data::Bool(true), Quality::Fresh));
        assert!(!in_states(
            &["true".into()],
            &Data::Bool(true),
            Quality::Unavailable
        ));
        assert!(in_states(
            &["heat".into()],
            &Data::Text("heat".into()),
            Quality::Stale
        ));
    }

    #[test]
    fn readings_are_thinned_within_their_bound() {
        let mut p = Points::default();
        for i in 0..(MAX_POINTS as i64 * 3) {
            p.add(i * 1000, i as f64);
        }
        assert!(p.len() <= MAX_POINTS);
        assert!(p.len() > MAX_POINTS / 4);
        assert_eq!(p.figure(Stat::Max), Some((MAX_POINTS * 3 - 1) as f64));
        let mut q = Points::default();
        for (t, v) in [(0, 1.0), (10, 5.0), (20, 3.0)] {
            q.add(t, v);
        }
        assert_eq!(q.figure(Stat::Median), Some(3.0));
        assert_eq!(q.next(15, Some(100)), Some(100));
        q.forget_before(5);
        assert_eq!(q.figure(Stat::Change), Some(-2.0));
    }
}
