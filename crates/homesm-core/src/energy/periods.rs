//! The periods of `GET /energy` (docs/contracts/api.md, "Energy", "The
//! period" and "Comparing"; architecture.md, "Energy", Periods): the day,
//! week, month, year or electricity billing cycle of the home's time zone
//! that holds an instant, or a chosen period; the period compared with it
//! (the one of the same kind before, or the same local dates a year
//! before); the moment the compared period is cut at while the one asked
//! runs; a period's local calendar months; and the spans of time to read
//! for both. Pure arithmetic of local days and clock times: no database and
//! no model, so each rule is tested here on its own.

use homesm_base::time::{Civil, DAY, HOUR, SECOND, civil_from_days, days_from_civil, days_in_month, weekday};
use homesm_base::tz::TimeZone;

/// What a period is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Day,
    /// Monday to Sunday.
    Week,
    Month,
    Year,
    /// The electricity billing cycle from its billing day, 1 to 31.
    Billing(u32),
    /// `from` to `to`, in whole hours.
    Chosen,
}

impl Kind {
    /// `period`'s value; `billing` with the home's billing day.
    pub fn parse(s: &str, billing_day: u32) -> Option<Kind> {
        Some(match s {
            "day" => Kind::Day,
            "week" => Kind::Week,
            "month" => Kind::Month,
            "year" => Kind::Year,
            "billing" => Kind::Billing(billing_day.clamp(1, 31)),
            _ => return None,
        })
    }
}

/// A period asked for: its kind and its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub kind: Kind,
    pub from: i64,
    pub to: i64,
}

/// Which period `compare` adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// The period of the same kind just before.
    Previous,
    /// The same local dates a year before.
    LastYear,
}

impl Compare {
    pub fn parse(s: &str) -> Option<Compare> {
        match s {
            "previous" => Some(Compare::Previous),
            "last_year" => Some(Compare::LastYear),
            _ => None,
        }
    }
}

/// How the figures of a period come: by day (`days`) or by local calendar
/// month (`months`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    #[default]
    Day,
    Month,
}

impl Group {
    pub fn parse(s: &str) -> Option<Group> {
        match s {
            "day" => Some(Group::Day),
            "month" => Some(Group::Month),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ local days

/// The year and month of a local day.
fn month_of(day: i64) -> (i64, u32) {
    let (y, m, _) = civil_from_days(day);
    (y, m)
}

fn next_month((y, m): (i64, u32)) -> (i64, u32) {
    if m == 12 { (y + 1, 1) } else { (y, m + 1) }
}

fn previous_month((y, m): (i64, u32)) -> (i64, u32) {
    if m == 1 { (y - 1, 12) } else { (y, m - 1) }
}

/// The local day numbered `d` of a month; a number past the month's end
/// falls on its last day (31 in February: the 28th, the 29th in a leap
/// year).
fn day_of_month((y, m): (i64, u32), d: u32) -> i64 {
    days_from_civil(y, m, d.clamp(1, days_in_month(y, m)))
}

/// The local midnight that starts a local day.
pub fn midnight(tz: &TimeZone, day: i64) -> i64 {
    tz.at_day_time(day, 0)
}

/// The last local day of the calendar month that holds a local day.
pub fn month_end(day: i64) -> i64 {
    day_of_month(next_month(month_of(day)), 1) - 1
}

/// The billing cycle that holds a local day, from its billing day's local
/// day to the next cycle's (the end not included): with the 31st, 31
/// January to 28 February (29 in a leap year), then to 31 March.
pub fn billing_days(billing_day: u32, day: i64) -> (i64, i64) {
    let mut month = month_of(day);
    if day < day_of_month(month, billing_day) {
        month = previous_month(month);
    }
    (
        day_of_month(month, billing_day),
        day_of_month(next_month(month), billing_day),
    )
}

/// The local days of the period of `kind` (not a chosen one) that holds a
/// local day: its first, and the first after it.
fn days_holding(kind: Kind, day: i64) -> (i64, i64) {
    match kind {
        Kind::Week => {
            let monday = day - i64::from((weekday(day) + 6) % 7);
            (monday, monday + 7)
        }
        Kind::Month => {
            let m = month_of(day);
            (day_of_month(m, 1), day_of_month(next_month(m), 1))
        }
        Kind::Year => {
            let (y, _) = month_of(day);
            (days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1))
        }
        Kind::Billing(b) => billing_days(b, day),
        Kind::Day | Kind::Chosen => (day, day + 1),
    }
}

/// The period of `kind` (not a chosen one) of the home's time zone that
/// holds `at`.
pub fn holding(tz: &TimeZone, kind: Kind, at: i64) -> Period {
    let (a, b) = days_holding(kind, tz.local_day(at));
    Period {
        kind,
        from: midnight(tz, a),
        to: midnight(tz, b),
    }
}

/// A chosen period, `from` to `to`.
pub fn chosen(from: i64, to: i64) -> Period {
    Period {
        kind: Kind::Chosen,
        from,
        to,
    }
}

/// The same local date a year before; 29 February takes 28 February.
pub fn year_before(day: i64) -> i64 {
    let (y, m, d) = civil_from_days(day);
    day_of_month((y - 1, m), d)
}

// ------------------------------------------------------------------ clock times

/// The local day of an instant and its local clock time, in milliseconds
/// since that day's midnight.
pub fn clock(tz: &TimeZone, t: i64) -> (i64, i64) {
    let local = t + tz.offset_at(t) * SECOND;
    (local.div_euclid(DAY), local.rem_euclid(DAY))
}

/// The instant of a local clock time (`ms` since midnight) on a local day.
/// A clock time that does not exist that day, in the hour skipped when the
/// clocks go forward, takes the first after it, the moment they change
/// (02:30 the night they go from 02:00 to 03:00: 03:00); one that comes
/// twice, when they go back, its first.
pub fn at_clock(tz: &TimeZone, day: i64, ms: i64) -> i64 {
    let want = day * DAY + ms;
    let wall = |u: i64| u + tz.offset_at(u) * SECOND;
    // The earlier instant of a clock time that comes twice; in the hour
    // skipped, an instant past the change.
    let t = tz.instant(&Civil::from_ms(want, 0));
    if wall(t) == want {
        return t;
    }
    // In the hour skipped: the earliest instant whose clock reads `want` or
    // later. The clock moves on in time but for that one jump around here,
    // so it is found by halving.
    let (mut lo, mut hi) = (t - 3 * HOUR, t + 3 * HOUR);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if wall(mid) >= want {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// The same local date and clock time a year before, 29 February taking
/// 28 February.
fn instant_year_before(tz: &TimeZone, t: i64) -> i64 {
    let (day, ms) = clock(tz, t);
    at_clock(tz, year_before(day), ms)
}

// ------------------------------------------------------------------ comparing

/// The bounds of the period compared with `p`. `Previous`: the day, week,
/// month, year or billing cycle before; for a chosen period, as many hours
/// ending at its start. `LastYear`: the same local dates a year before, the
/// same day, month or year; for a week, the Monday-to-Sunday week that
/// holds the date a year before its Thursday (so the same week whichever
/// instant of it was asked, sharing 5 or 6 of its dates); for a billing
/// cycle, the cycle that
/// starts in the same month a year before; for a chosen period, each end
/// at the same local date and clock time a year before.
pub fn compared(tz: &TimeZone, p: &Period, how: Compare) -> (i64, i64) {
    let first = tz.local_day(p.from);
    let days = |(a, b): (i64, i64)| (midnight(tz, a), midnight(tz, b));
    match (how, p.kind) {
        (Compare::Previous, Kind::Chosen) => (p.from - (p.to - p.from), p.from),
        (Compare::LastYear, Kind::Chosen) => (instant_year_before(tz, p.from), instant_year_before(tz, p.to)),
        (Compare::Previous, kind) => days(days_holding(kind, first - 1)),
        (Compare::LastYear, Kind::Week) => days(days_holding(Kind::Week, year_before(first + 3))),
        (Compare::LastYear, Kind::Billing(b)) => {
            let (y, m) = month_of(first);
            let month = (y - 1, m);
            days((day_of_month(month, b), day_of_month(next_month(month), b)))
        }
        (Compare::LastYear, kind) => days(days_holding(kind, year_before(first))),
    }
}

/// While the period asked runs (its start at or before `now`, its end
/// after): the moment the compared period (`from`, `to`) is cut at. A
/// chosen period's `previous`, as many hours ending at its start, is cut at
/// its start plus the time the asked one has run, so both have run as many
/// hours; any other on the same day of the period, counted from its start,
/// at the same local clock time as now, by local clock, not by elapsed
/// hours. Past the end of a shorter compared period, its end, and never
/// before its start. None for a period that has ended (compared whole) or
/// not begun (the compared one runs to now).
pub fn cut(tz: &TimeZone, asked: &Period, how: Compare, (from, to): (i64, i64), now: i64) -> Option<i64> {
    if now < asked.from || now >= asked.to {
        return None;
    }
    let at = if asked.kind == Kind::Chosen && how == Compare::Previous {
        from + (now - asked.from)
    } else {
        let (day, ms) = clock(tz, now);
        at_clock(tz, tz.local_day(from) + (day - tz.local_day(asked.from)), ms)
    };
    Some(at.clamp(from, to.max(from)))
}

// ------------------------------------------------------------------ months and reads

/// The local calendar months of a period that hold one of its days begun
/// (`days`, their midnights, oldest first), each cut to the period: from
/// its 1st's midnight, or the period's start when later, to the next
/// month's, or the period's end when earlier.
pub fn months(tz: &TimeZone, from: i64, to: i64, days: &[i64]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut last = None;
    for d in days {
        let m = month_of(tz.local_day(*d));
        if last == Some(m) {
            continue;
        }
        last = Some(m);
        out.push((
            midnight(tz, day_of_month(m, 1)).max(from),
            midnight(tz, day_of_month(next_month(m), 1)).min(to),
        ));
    }
    out
}

/// The spans of time whose rows answer a period and the one compared with
/// it, oldest first: each period's, and of two that overlap the later
/// one's part after the earlier's end, so no hour is read twice and no span
/// is longer than one of the periods.
pub fn spans(a: (i64, i64), b: Option<(i64, i64)>) -> Vec<(i64, i64)> {
    let Some(b) = b else { return vec![a] };
    let (first, second) = if b.0 < a.0 { (b, a) } else { (a, b) };
    if second.0 >= first.1 {
        vec![first, second]
    } else if second.1 > first.1 {
        vec![first, (first.1, second.1)]
    } else {
        vec![first]
    }
}

#[cfg(test)]
mod tests;
