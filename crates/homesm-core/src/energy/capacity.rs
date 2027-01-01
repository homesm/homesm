//! The capacity fee (docs/contracts/api.md, "Energy", "The capacity fee"):
//! a fee on a kW figure of each local calendar month's peaks of energy
//! drawn from the grid, by an electricity tariff's `capacity_fee`
//! (tariffs.rs, [`CapacityFee`]).
//!
//! The energy drawn is the grid's as `grid.drawn_wh` counts it, several grid
//! parts netted: a closed day's from its document (days.rs: its hours'
//! `drawn_wh` and its quarter hours drawn, kept when it closed), every
//! other day of the month from the rows as the rollup counts a day, with
//! what the history holds not written yet ([`super::days::from_rows`]).
//! Only hours and quarter hours that have ended count; an hour counts in
//! the local day it starts in.
//!
//! - **The figure** by the month's basis (the newest tariff with a capacity
//!   fee in force in it by then): `top3_hours_month` the mean of its three
//!   highest days' highest hours, a day missing counting 0;
//!   `top_quarter_hour_month` its highest quarter hour × 4;
//!   `mean_12_monthly_peaks` the mean of the highest quarter hours of the
//!   month and of the eleven before it that have one. The kW billed is the
//!   larger of the figure and the tariff's `min_kw`.
//! - **The fee** of a month: `per_kw` × the kW billed, or the amount of the
//!   step it falls in, a twelfth of it with `per` `year`; spread over the
//!   month's days as a monthly standing charge is, each day by the tariff in
//!   force that day, none on a day under a tariff without a capacity fee.
//! - **Now**, in the running month: the hour running now (the quarter hour
//!   with a basis of quarter hours) projected to its end from what it drew
//!   so far and the grid's drawn power now, and the threshold it must stay
//!   under not to raise the figure ([`threshold`]), which the alert before
//!   a new peak compares the projection with (the Energy device reads
//!   both through [`now_of`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::time::{HOUR, civil_from_days, days_from_civil, format_rfc3339};
use homesm_base::tz::TimeZone;
use serde_json::{Value as Json, json};

use super::quarters::QUARTER;
use super::round;
use super::tariffs::{self, Basis, CapacityCharge, CapacityFee, Per, Tariff, Tariffs};
use crate::core::{Core, lock};

/// The hours `top3_hours_month` bills a month's mean of.
pub const MAX_PEAKS: usize = 3;
/// The peaks given at most (`capacity.peaks`): a month's and the eleven
/// before it with `mean_12_monthly_peaks`.
pub const MAX_LISTED: usize = 12;
/// The months before a month that `mean_12_monthly_peaks` counts.
pub const MEAN_MONTHS: i64 = 12;
/// The months a period's capacity fee is worked out for, at most: a
/// period of at most 401 days holds no more.
pub const MAX_MONTHS: usize = 15;

// ------------------------------------------------------------------ the arithmetic

/// One local day's energy drawn from the grid, as the fee counts it: its
/// hours and its quarter hours that have ended (start, Wh), oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DayDrawn {
    /// The local day.
    pub day: i64,
    pub hours: Vec<(i64, f64)>,
    pub quarters: Vec<(i64, f64)>,
}

impl DayDrawn {
    /// Its highest hour, the earliest of equals.
    fn top_hour(&self) -> Option<(i64, f64)> {
        top(&self.hours)
    }

    fn top_quarter(&self) -> Option<(i64, f64)> {
        top(&self.quarters)
    }
}

/// The highest of `(start, Wh)`, the earliest of equals.
fn top(list: &[(i64, f64)]) -> Option<(i64, f64)> {
    list.iter()
        .copied()
        .fold(None, |best: Option<(i64, f64)>, x| match best {
            Some(b) if b.1 >= x.1 => Some(b),
            _ => Some(x),
        })
}

/// A peak: its hour's or quarter hour's start and its mean power, kW.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Peak {
    pub start: i64,
    pub kw: f64,
}

/// The three highest days' highest hours of a month, the highest first,
/// and their mean, a day missing counting 0: two high hours of one day
/// count once.
pub(crate) fn top3_hours(days: &[DayDrawn]) -> (Vec<Peak>, f64) {
    let mut tops: Vec<Peak> = days
        .iter()
        .filter_map(DayDrawn::top_hour)
        .map(|(start, wh)| Peak {
            start,
            kw: wh / 1000.0,
        })
        .collect();
    tops.sort_by(|a, b| b.kw.total_cmp(&a.kw).then(a.start.cmp(&b.start)));
    tops.truncate(MAX_PEAKS);
    let kw = tops.iter().map(|p| p.kw).sum::<f64>() / MAX_PEAKS as f64;
    (tops, kw)
}

/// A month's highest quarter hour, as a mean power (its kWh × 4).
pub(crate) fn top_quarter_hour(days: &[DayDrawn]) -> Option<Peak> {
    top(&days.iter().filter_map(DayDrawn::top_quarter).collect::<Vec<_>>()).map(|(start, wh)| Peak {
        start,
        kw: wh * 4.0 / 1000.0,
    })
}

/// A month's figure by its basis: its peaks and the kW figure.
/// `before`: for `mean_12_monthly_peaks`, the highest quarter hours of the
/// eleven months before that have one.
/// With `mean_12_monthly_peaks` each month's peak is raised to `min_kw`
/// before the mean (Fluvius' rule).
pub(crate) fn figure(
    basis: Basis,
    days: &[DayDrawn],
    before: &[Peak],
    min_kw: Option<f64>,
) -> (Vec<Peak>, f64) {
    match basis {
        Basis::Top3HoursMonth => top3_hours(days),
        Basis::TopQuarterHourMonth => {
            let p = top_quarter_hour(days);
            (p.into_iter().collect(), p.map_or(0.0, |p| p.kw))
        }
        Basis::Mean12MonthlyPeaks => {
            let own = top_quarter_hour(days);
            let n = before.len() + 1;
            let least = min_kw.unwrap_or(0.0);
            let kw = (before.iter().map(|p| p.kw.max(least)).sum::<f64>()
                + own.map_or(0.0, |p| p.kw).max(least))
                / n as f64;
            let mut peaks: Vec<Peak> = before.iter().copied().chain(own).collect();
            peaks.sort_by(|a, b| b.kw.total_cmp(&a.kw).then(a.start.cmp(&b.start)));
            peaks.truncate(MAX_LISTED);
            (peaks, kw)
        }
    }
}

/// The kW a fee bills for a figure: the larger of it and `min_kw`.
pub(crate) fn billed_kw(fee: &CapacityFee, kw: f64) -> f64 {
    kw.max(fee.min_kw.unwrap_or(0.0))
}

/// A month's fee for a figure: `per_kw` × the kW billed, or the amount of
/// the step the kW billed falls in (above the step before's top up to its
/// own); a twelfth of it with `per` `year`.
pub(crate) fn month_fee(fee: &CapacityFee, kw: f64) -> f64 {
    let kw = billed_kw(fee, kw);
    let amount = match &fee.charge {
        CapacityCharge::PerKw(x) => x * kw,
        CapacityCharge::Steps(steps) => steps
            .iter()
            .find(|(top, _)| top.is_none_or(|t| kw <= t))
            .or(steps.last())
            .map_or(0.0, |(_, a)| *a),
    };
    match fee.per {
        Some(Per::Year) => amount / 12.0,
        _ => amount,
    }
}

/// What the hour (or quarter hour) running now must stay under not to
/// raise the month's figure: with `top3_hours_month` the higher of the
/// day's highest hour so far and the lowest of the three highest other
/// days' highest hours (0 while fewer than three other days count); with a
/// basis of quarter hours the month's highest quarter hour so far. kW.
pub(crate) fn threshold(basis: Basis, days: &[DayDrawn], today: i64) -> f64 {
    match basis {
        Basis::Top3HoursMonth => {
            let own = days
                .iter()
                .filter(|d| d.day == today)
                .filter_map(DayDrawn::top_hour)
                .map(|(_, wh)| wh / 1000.0)
                .fold(0.0, f64::max);
            let mut others: Vec<f64> = days
                .iter()
                .filter(|d| d.day != today)
                .filter_map(DayDrawn::top_hour)
                .map(|(_, wh)| wh / 1000.0)
                .collect();
            others.sort_by(|a, b| b.total_cmp(a));
            let third = match others.len() {
                n if n >= MAX_PEAKS => others[MAX_PEAKS - 1],
                _ => 0.0,
            };
            own.max(third)
        }
        Basis::TopQuarterHourMonth | Basis::Mean12MonthlyPeaks => {
            top_quarter_hour(days).map_or(0.0, |p| p.kw)
        }
    }
}

/// A running hour or quarter hour from `start` to `end`, projected to its
/// end at `now` from its `wh` so far and the drawn power now (`w`, 0 while
/// returning): (its kWh so far + the power now × the hours left) ÷ its
/// hours. kW.
pub(crate) fn projected(start: i64, end: i64, wh: f64, w: f64, now: i64) -> f64 {
    let len = (end - start).max(1) as f64 / HOUR as f64;
    let left = (end - now).clamp(0, (end - start).max(0)) as f64 / HOUR as f64;
    (wh.max(0.0) / 1000.0 + w.max(0.0) / 1000.0 * left) / len
}

/// The grid's drawn power now for the projection, in W: with
/// `phases_apart` the phases' powers drawn, each above zero, added (as a
/// meter that does not net counts), else the grid's above zero; the grid's
/// too while it has no phases.
pub(crate) fn drawn_now(grid_w: Option<f64>, phases_w: &[f64], apart: bool) -> f64 {
    if apart && !phases_w.is_empty() {
        phases_w.iter().map(|w| w.max(0.0)).sum()
    } else {
        grid_w.unwrap_or(0.0).max(0.0)
    }
}

// ------------------------------------------------------------------ months

/// A local day's calendar month: its first and last local day.
pub(crate) fn month_of(day: i64) -> (i64, i64) {
    let (y, m, _) = civil_from_days(day);
    (days_from_civil(y, m, 1), super::periods::month_end(day))
}

/// The local day that starts the month `n` months before the month
/// starting `first`.
fn months_back(first: i64, n: i64) -> i64 {
    let (y, m, _) = civil_from_days(first);
    let k = y * 12 + i64::from(m) - 1 - n;
    days_from_civil(
        k.div_euclid(12),
        u32::try_from(k.rem_euclid(12) + 1).unwrap_or(1),
        1,
    )
}

/// The electricity tariff in force on a local day, if it has a capacity
/// fee.
fn fee_on(list: &[Tariff], day: i64) -> Option<&CapacityFee> {
    tariffs::in_force(list, day).and_then(|i| list[i].capacity_fee.as_ref())
}

/// One month's figure as counted up to `until`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Month {
    pub first: i64,
    pub last: i64,
    /// Its local midnights, UTC ms: its start and the next month's.
    pub span: (i64, i64),
    pub basis: Basis,
    pub peaks: Vec<Peak>,
    /// The figure (before `min_kw`).
    pub kw: f64,
    /// The kW billed by the basis's tariff (with its `min_kw`).
    pub billed_kw: f64,
    /// While the month runs and the answer holds now: the hour or quarter
    /// hour running now, projected, and the threshold.
    pub now: Option<RunningNow>,
}

/// The hour (or quarter hour) running now, projected to its end, and what
/// it must stay under not to raise the bill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunningNow {
    pub start: i64,
    pub end: i64,
    pub kw: f64,
    pub threshold_kw: f64,
}

/// The basis of a month by `until`: that of the newest tariff with a
/// capacity fee in force on one of its days from its first to `last`.
fn basis_of(list: &[Tariff], first: i64, last: i64) -> Option<(Basis, &CapacityFee)> {
    (first..=last)
        .rev()
        .find_map(|d| fee_on(list, d))
        .map(|f| (f.basis, f))
}

/// A month's figure from its days drawn up to `until`; with `running` (the
/// running hour's and quarter hour's start and Wh so far, the drawn power
/// now in W, and now), its projection and threshold.
pub(crate) fn month(
    list: &[Tariff],
    (first, last): (i64, i64),
    last_counted: i64,
    days: &[DayDrawn],
    before: &[Peak],
    running: Option<Running>,
) -> Option<Month> {
    let (basis, fee) = basis_of(list, first, last_counted.min(last))?;
    let (peaks, kw) = figure(basis, days, before, fee.min_kw);
    let now = running.map(|r| {
        let quarterly = basis != Basis::Top3HoursMonth;
        let (start, len, wh) = match quarterly {
            true => (r.quarter.0, QUARTER, r.quarter.1),
            false => (r.hour.0, HOUR, r.hour.1),
        };
        RunningNow {
            start,
            end: start + len,
            kw: projected(start, start + len, wh, r.w, r.now),
            threshold_kw: threshold(basis, days, r.today),
        }
    });
    Some(Month {
        first,
        last,
        span: (0, 0),
        basis,
        peaks,
        kw,
        billed_kw: billed_kw(fee, kw),
        now,
    })
}

/// What runs now: the hour and the quarter hour running (start, Wh drawn
/// so far), the grid's drawn power now (W), the local day and now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Running {
    pub hour: (i64, f64),
    pub quarter: (i64, f64),
    pub w: f64,
    pub today: i64,
    pub now: i64,
}

/// The fee of the local days `days` (each in one of `months`): each day
/// `month_fee` of the tariff in force that day at its month's figure ÷ its
/// month's days; none on a day under a tariff without a capacity fee.
/// By month, as `months` are ordered.
pub(crate) fn fees(list: &[Tariff], months: &[Month], days: &[i64]) -> Vec<f64> {
    let mut out = vec![0.0; months.len()];
    for d in days {
        let Some(j) = months.iter().position(|m| m.first <= *d && *d <= m.last) else {
            continue;
        };
        let m = &months[j];
        if let Some(f) = fee_on(list, *d) {
            out[j] += month_fee(f, m.kw) / (m.last - m.first + 1) as f64;
        }
    }
    out
}

// ------------------------------------------------------------------ the answer

/// A period's capacity fee: its months' figures and each month's share of
/// the fee over the period's days.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Capacity {
    pub months: Vec<Month>,
    /// Each month's fee over the period's days that have begun.
    pub fees: Vec<f64>,
}

impl Capacity {
    /// The period's fee.
    pub fn fee(&self) -> f64 {
        self.fees.iter().sum()
    }

    /// The fee of the period's days within the month that holds `start`
    /// (UTC ms), for `months[].capacity_fee`.
    pub fn fee_of_month(&self, start: i64) -> Option<f64> {
        self.months
            .iter()
            .position(|m| m.span.0 <= start && start < m.span.1)
            .map(|j| self.fees[j])
    }

    /// `EnergyCapacity`: `fee`; for a period within one month its basis,
    /// peaks and kW billed; in
    /// an answer whose period holds now, the running month's projection and
    /// threshold.
    pub fn json(&self) -> Json {
        let mut v = json!({ "fee": round(self.fee(), 4) });
        if let [m] = self.months.as_slice() {
            v["basis"] = json!(match m.basis {
                Basis::Top3HoursMonth => "top3_hours_month",
                Basis::TopQuarterHourMonth => "top_quarter_hour_month",
                Basis::Mean12MonthlyPeaks => "mean_12_monthly_peaks",
            });
            v["peaks"] = m
                .peaks
                .iter()
                .map(|p| json!({ "start": format_rfc3339(p.start), "kw": round(p.kw, 3) }))
                .collect();
            v["kw"] = json!(round(m.billed_kw, 3));
        }
        if let Some(n) = self.months.iter().find_map(|m| m.now) {
            v["projected"] = json!({
                "start": format_rfc3339(n.start),
                "end": format_rfc3339(n.end),
                "kw": round(n.kw, 3),
            });
            v["threshold_kw"] = json!(round(n.threshold_kw, 3));
        }
        v
    }
}

// ------------------------------------------------------------------ the reading

/// What a period's capacity fee is asked for.
#[derive(Debug, Clone)]
pub(crate) struct Ask {
    pub home: String,
    pub tz: TimeZone,
    pub tariffs: Arc<Tariffs>,
    /// The period's local days that have begun.
    pub days: Vec<i64>,
    /// What counts ends here: now, or a compared period's cut; an hour that
    /// ends by it has ended, the one it falls in runs.
    pub until: i64,
    /// Now, while the period holds it (never in `compare`): the running
    /// month's projection, with the grid's power now.
    pub now: Option<Power>,
}

/// The grid's power now, as the live topic has it (energy/live.rs): the
/// grid parts' together and each phase's, positive drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Power {
    pub at: i64,
    pub grid_w: Option<f64>,
    pub phases_w: Vec<f64>,
}

/// The months of a period's days with a capacity fee in force on one of
/// them; none without one.
fn months_asked(list: &[Tariff], days: &[i64]) -> Vec<(i64, i64)> {
    if !days.iter().any(|d| fee_on(list, *d).is_some()) {
        return Vec::new();
    }
    let mut out: Vec<(i64, i64)> = Vec::new();
    for d in days {
        let m = month_of(*d);
        if out.last() != Some(&m) {
            out.push(m);
        }
    }
    out.truncate(MAX_MONTHS);
    out
}

/// What the fee reads of a closed day that has ended: its highest hour
/// drawn and its highest quarter hour, the earliest of equals, as
/// [`DayDrawn`] finds them (an hour or a quarter hour of 0 among them), and
/// the quarter hour its document names its peak (`peak_quarter`, above 0),
/// which `mean_12_monthly_peaks` takes of the months before.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct DayPeaks {
    pub hour: Option<(i64, f64)>,
    pub quarter: Option<(i64, f64)>,
    pub peak_quarter: Option<(i64, f64)>,
}

impl DayPeaks {
    /// Of a day's document, every hour and quarter hour of it ended.
    pub(crate) fn of(doc: &super::days::DayDoc) -> DayPeaks {
        let d = drawn_of(doc, i64::MAX);
        DayPeaks {
            hour: d.top_hour(),
            quarter: d.top_quarter(),
            peak_quarter: doc.peak_quarter,
        }
    }

    /// As `energy_sum`'s columns keep them (days.rs, `Peaks`).
    pub(crate) fn from_columns([hour, quarter, peak_quarter]: super::days::Peaks) -> DayPeaks {
        DayPeaks {
            hour,
            quarter,
            peak_quarter,
        }
    }

    /// The day `day` as the fee counts it: its highest hour and quarter
    /// hour, all a basis reads of a day that has ended.
    fn drawn(&self, day: i64) -> DayDrawn {
        DayDrawn {
            day,
            hours: self.hour.into_iter().collect(),
            quarters: self.quarter.into_iter().collect(),
        }
    }
}

/// What the fee reads of a closed month (`energy_month`'s columns, made
/// from its days' [`DayPeaks`]): its three highest days' highest hours,
/// ordered as `top3_hours_month` orders them; its highest quarter hour, the
/// earliest of equals; and its highest peak quarter hour, the earliest of
/// equals, as `mean_12_monthly_peaks` folds a month's days. Each a start
/// and Wh: a month's figure from them is its days' to the last bit.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MonthPeaks {
    pub hours: Vec<(i64, f64)>,
    pub quarter: Option<(i64, f64)>,
    pub peak_quarter: Option<(i64, f64)>,
}

impl MonthPeaks {
    /// Of a month's days, oldest first.
    pub(crate) fn of<'a>(days: impl IntoIterator<Item = &'a DayPeaks>) -> MonthPeaks {
        let mut m = MonthPeaks::default();
        let mut quarters = Vec::new();
        for d in days {
            m.hours.extend(d.hour);
            quarters.extend(d.quarter);
            if let Some(p) = d.peak_quarter {
                let kw = |x: (i64, f64)| x.1 * 4.0 / 1000.0;
                if m.peak_quarter.is_none_or(|e| kw(p) > kw(e)) {
                    m.peak_quarter = Some(p);
                }
            }
        }
        m.hours
            .sort_by(|a, b| (b.1 / 1000.0).total_cmp(&(a.1 / 1000.0)).then(a.0.cmp(&b.0)));
        m.hours.truncate(MAX_PEAKS);
        m.quarter = top(&quarters);
        m
    }

    /// The month whose first local day is `first` as the fee counts its
    /// days: a day for each of its highest hours, its highest quarter hour
    /// with the first.
    fn drawn(&self, first: i64) -> Vec<DayDrawn> {
        let mut out: Vec<DayDrawn> = self
            .hours
            .iter()
            .map(|h| DayDrawn {
                day: first,
                hours: vec![*h],
                quarters: Vec::new(),
            })
            .collect();
        if let Some(q) = self.quarter {
            match out.first_mut() {
                Some(d) => d.quarters.push(q),
                None => out.push(DayDrawn {
                    day: first,
                    hours: Vec::new(),
                    quarters: vec![q],
                }),
            }
        }
        out
    }
}

/// The closed days an answer read from their documents in one walk
/// (days.rs, `from_documents`): every local day of `range` (first, last)
/// that had a document, with its peaks, and the closed months it read from
/// their summaries, by their first day.
#[derive(Debug, Clone, Default)]
pub(crate) struct Held {
    pub range: (i64, i64),
    pub days: BTreeMap<i64, DayPeaks>,
    pub months: BTreeMap<i64, MonthPeaks>,
}

/// A day's drawn energy from its document (or its day worked out from the
/// rows), its hours and quarter hours that ended by `until`.
fn drawn_of(doc: &super::days::DayDoc, until: i64) -> DayDrawn {
    let q0 = doc.start - doc.start.rem_euclid(QUARTER);
    DayDrawn {
        day: doc.day,
        hours: doc
            .home_hours
            .iter()
            .filter(|h| h.start + HOUR <= until)
            .map(|h| (h.start, h.drawn_wh.unwrap_or(0.0)))
            .collect(),
        quarters: doc
            .drawn_quarters
            .iter()
            .enumerate()
            .filter_map(|(i, x)| x.map(|x| (q0 + i as i64 * QUARTER, x)))
            .filter(|(t, _)| *t + QUARTER <= until)
            .collect(),
    }
}

/// One month's days as the fee reads them ([`days_of`]): each day drawn,
/// the running hour's and quarter hour's Wh so far, and the peak quarter
/// hour of each day with a document, oldest first.
type MonthDays = (Vec<DayDrawn>, BTreeMap<i64, f64>, Vec<Option<(i64, f64)>>);

/// The days of a home from `first` to `last` (local) up to `until`: the
/// closed ones from their summaries' figures (those `held` covers as the
/// answer read them), a closed day `until` falls in from its whole
/// document, the rest from the rows (with what the history holds); with
/// the running hour's and quarter hour's Wh so far.
fn days_of(
    core: &Core,
    dbs: &crate::db::Dbs,
    ask: &Ask,
    (first, last): (i64, i64),
    held: Option<&Held>,
) -> Result<MonthDays, String> {
    let last = last.min(ask.tz.local_day(ask.until));
    let mut by: BTreeMap<i64, DayDrawn> = BTreeMap::new();
    let mut peaks: BTreeMap<i64, Option<(i64, f64)>> = BTreeMap::new();
    let mut so_far = BTreeMap::new();
    if last < first {
        return Ok((Vec::new(), so_far, Vec::new()));
    }
    // A closed month the answer read from its summary, or that has one.
    let whole = super::periods::midnight(&ask.tz, last + 1) <= ask.until && last == month_of(first).1;
    let covered = held.is_some_and(|h| h.range.0 <= first && last <= h.range.1);
    let kept = match held.and_then(|h| h.months.get(&first)) {
        Some(m) => Some(m.clone()),
        None if whole && !covered => super::days::month_peaks(&dbs.stats, &ask.home, first)?,
        None => None,
    };
    if let Some(m) = kept.filter(|_| whole) {
        return Ok((m.drawn(first), so_far, vec![m.peak_quarter]));
    }
    // The days the answer's walk covered, from what it read; the others
    // from their documents.
    let (wa, wz) = held.map_or((i64::MAX, i64::MIN), |h| h.range);
    let (wa, wz) = (wa.max(first), wz.min(last));
    let mut own = vec![(first, last)];
    if wa <= wz {
        own = vec![(first, wa - 1), (wz + 1, last)];
        for (day, p) in held.map(|h| h.days.range(wa..=wz)).into_iter().flatten() {
            by.insert(*day, p.drawn(*day));
            peaks.insert(*day, p.peak_quarter);
        }
    }
    for (a, z) in own.into_iter().filter(|(a, z)| a <= z) {
        super::days::each_peaks(&dbs.stats, &ask.home, a..z + 1, |day, p| {
            if super::periods::midnight(&ask.tz, day + 1) <= ask.until {
                let p = DayPeaks::from_columns(p);
                by.insert(day, p.drawn(day));
                peaks.insert(day, p.peak_quarter);
            } else if let Some(doc) = super::days::doc_of(&dbs.stats, &ask.home, day)? {
                by.insert(day, drawn_of(&doc, ask.until));
                peaks.insert(day, doc.peak_quarter);
            }
            Ok(())
        })?;
    }
    let peaks = peaks.into_values().collect();
    // The days with no document, from the first of them on.
    if let Some(open) = (first..=last).find(|d| !by.contains_key(d)) {
        let now = ask.until;
        for doc in super::days::from_rows(core, dbs, &ask.home, open..last + 1, now)? {
            // The running hour and quarter hour, drawn so far.
            for h in &doc.home_hours {
                if h.start <= now && now < h.start + HOUR {
                    so_far.insert(h.start, h.drawn_wh.unwrap_or(0.0));
                }
            }
            let q0 = doc.start - doc.start.rem_euclid(QUARTER);
            for (i, x) in doc.drawn_quarters.iter().enumerate() {
                let t = q0 + i as i64 * QUARTER;
                if t <= now && now < t + QUARTER {
                    so_far.insert(t, x.unwrap_or(0.0));
                }
            }
            by.insert(doc.day, drawn_of(&doc, ask.until));
        }
    }
    Ok((by.into_values().collect(), so_far, peaks))
}

/// A day's peak quarter hour folded into its month's, `by_month` keyed by
/// the month's first day: the highest, the earliest of equals.
fn fold_peak(by_month: &mut BTreeMap<i64, Peak>, day: i64, peak: Option<(i64, f64)>) {
    if let Some((start, wh)) = peak {
        let p = Peak {
            start,
            kw: wh * 4.0 / 1000.0,
        };
        let e = by_month.entry(month_of(day).0).or_insert(p);
        if p.kw > e.kw {
            *e = p;
        }
    }
}

/// The highest quarter hour of each month of the local days `days` that
/// has one, from their summaries' figures, into `by_month`.
fn quarter_peaks(
    dbs: &crate::db::Dbs,
    ask: &Ask,
    days: std::ops::Range<i64>,
    by_month: &mut BTreeMap<i64, Peak>,
) -> Result<(), String> {
    // The whole months from their summaries, the others' days from theirs.
    let mut whole: Vec<i64> = Vec::new();
    super::days::each_month_peaks(&dbs.stats, &ask.home, days.clone(), |first, m| {
        fold_peak(by_month, first, m.peak_quarter);
        whole.push(first);
        Ok(())
    })?;
    let mut d = days.start;
    while d < days.end {
        let (first, last) = month_of(d);
        let end = (last + 1).min(days.end);
        if !whole.contains(&first) {
            super::days::each_peaks(&dbs.stats, &ask.home, d..end, |day, [_, _, peak]| {
                fold_peak(by_month, day, peak);
                Ok(())
            })?;
        }
        d = end;
    }
    Ok(())
}

/// A period's capacity fee, read on the database thread; none without a
/// capacity fee in force on one of its days. `held`: the closed days the
/// answer read already, taken from it, not read again. With
/// `mean_12_monthly_peaks`, the eleven months before the first month asked
/// are read once; each later month's take the months before it from the
/// months read.
pub(crate) fn read(
    core: &Core,
    dbs: &crate::db::Dbs,
    ask: &Ask,
    held: Option<&Held>,
) -> Result<Option<Capacity>, String> {
    let list = ask.tariffs.of(tariffs::ELECTRICITY);
    let asked = months_asked(list, &ask.days);
    if asked.is_empty() {
        return Ok(None);
    }
    let apart = super::roles_api::phases_apart(&dbs.home, &ask.home)?;
    let power_now = ask
        .now
        .as_ref()
        .map(|p| (p.at, drawn_now(p.grid_w, &p.phases_w, apart)));
    let last_counted = ask.tz.local_day(ask.until);
    let mean12 = |(first, last): (i64, i64)| {
        matches!(
            basis_of(list, first, last_counted.min(last)),
            Some((Basis::Mean12MonthlyPeaks, _))
        )
    };
    // Each month's highest quarter hour of its documents, by its first day.
    let mut by_month: BTreeMap<i64, Peak> = BTreeMap::new();
    let with_before = asked.iter().any(|m| mean12(*m));
    if with_before && let Some(&(first, _)) = asked.first() {
        quarter_peaks(
            dbs,
            ask,
            months_back(first, MEAN_MONTHS - 1)..first,
            &mut by_month,
        )?;
    }
    let mut months = Vec::with_capacity(asked.len());
    for (first, last) in asked {
        let (days, so_far, peaks) = days_of(core, dbs, ask, (first, last), held)?;
        let before: Vec<Peak> = match mean12((first, last)) {
            true => by_month
                .range(months_back(first, MEAN_MONTHS - 1)..first)
                .map(|(_, p)| *p)
                .collect(),
            false => Vec::new(),
        };
        if with_before {
            for p in peaks {
                fold_peak(&mut by_month, first, p);
            }
        }
        let running = power_now.and_then(|(now, w)| {
            let today = ask.tz.local_day(now);
            (first <= today && today <= last).then(|| {
                let hour = now - now.rem_euclid(HOUR);
                let quarter = now - now.rem_euclid(QUARTER);
                Running {
                    hour: (hour, so_far.get(&hour).copied().unwrap_or(0.0)),
                    quarter: (quarter, so_far.get(&quarter).copied().unwrap_or(0.0)),
                    w,
                    today,
                    now,
                }
            })
        });
        if let Some(mut m) = month(list, (first, last), last_counted, &days, &before, running) {
            m.span = (
                super::periods::midnight(&ask.tz, first),
                super::periods::midnight(&ask.tz, last + 1),
            );
            months.push(m);
        }
    }
    let fees = fees(list, &months, &ask.days);
    Ok(Some(Capacity { months, fees }))
}

/// Whether a home has a capacity fee to watch: a grid part, and an
/// electricity tariff (its own or the default) with a capacity fee; its
/// tariffs when it has. What the alert before a new peak is listed by.
pub(crate) fn of_home(m: &crate::model::Model, home: &str) -> Option<Arc<Tariffs>> {
    let (t, _) = m.tariffs.of(home)?;
    if !t
        .of(tariffs::ELECTRICITY)
        .iter()
        .any(|x| x.capacity_fee.is_some())
    {
        return None;
    }
    let mut homes = super::roles::HomesRoles::default();
    let grid = m.devices.values().filter(|d| d.home == home).any(|d| {
        d.info.parts.iter().any(|p| {
            super::roles::mains_role(m, &mut homes, &d.id, &p.part) == Some(super::roles::Role::Grid)
        })
    });
    grid.then_some(t)
}

/// The capacity fee's figures now in a home's running month, for the
/// Energy device (its values `capacity_peak`, `capacity_projected` and
/// `capacity_threshold`, and the alert before a new peak, which compares
/// `projected` with `threshold_kw`): none without a grid part or a capacity
/// fee in force today.
pub(crate) async fn now_of(core: &Arc<Core>, home: &str, now: i64) -> Result<Option<Month>, String> {
    let (tz, t) = {
        let m = lock(&core.model);
        (m.tz_of(home).clone(), of_home(&m, home))
    };
    let Some(t) = t else {
        return Ok(None);
    };
    let snap = super::live::snapshot(core, home);
    let power = Power {
        at: now,
        grid_w: snap.grid.map(|g| g.w),
        phases_w: snap.phases.iter().map(|p| p.w).collect(),
    };
    let ask = Ask {
        home: home.to_owned(),
        tz: tz.clone(),
        tariffs: t,
        days: vec![tz.local_day(now)],
        until: now,
        now: Some(power),
    };
    let c = core.clone();
    core.db
        .call(move |dbs| read(&c, dbs, &ask, None))
        .await
        .map(|c| c.and_then(|c| c.months.into_iter().next()))
}

#[cfg(test)]
#[path = "capacity/tests.rs"]
mod tests;
