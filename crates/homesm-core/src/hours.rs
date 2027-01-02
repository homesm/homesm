//! Hours: when a person's rights apply (`Validity` in the API), and the
//! weekly periods of days and hours a schedule helper is on during. Days and
//! times are the home's, in its time zone, so a period follows the clock
//! when it changes for summer time. Nothing here polls: whoever waits for a
//! validity to open or close asks for the instant and sleeps until then.

use homesm_base::time::{DAY, days_from_civil, days_in_month, parse_time_of_day, weekday};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// Weekly periods one validity may have: two a day.
pub const MAX_PERIODS: usize = 14;
/// Changes looked at when finding the next opening or closing: a month of
/// two a day. Further out the caller asks again later.
const LOOK_AHEAD: usize = 64;

/// Days of the week and a time from and to; `to` earlier than `from` runs
/// past midnight, `24:00` is the end of the day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Period {
    pub days: Vec<String>,
    pub from: String,
    pub to: String,
}

/// When rights apply: from the start of `from` to the end of `until`, and
/// within those days during the `weekly` periods when there are any, and
/// during the `group_weekly` periods of the person's group when it has any.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Validity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weekly: Vec<Period>,
    /// The weekly hours of the person's group: only in what a person has
    /// with their group (groups.rs), never stored or taken from a request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_weekly: Vec<Period>,
}

/// 0 = Sunday, as `homesm_base::time::weekday`.
pub fn day_index(d: &str) -> Option<u32> {
    Some(match d {
        "sun" => 0,
        "mon" => 1,
        "tue" => 2,
        "wed" => 3,
        "thu" => 4,
        "fri" => 5,
        "sat" => 6,
        _ => return None,
    })
}

/// Seconds since midnight of a time of day, with `24:00` as the end of the day.
fn seconds(s: &str) -> Option<u32> {
    if s == "24:00" {
        return Some(86_400);
    }
    parse_time_of_day(s)
}

/// The day number (days since 1970) of `YYYY-MM-DD`.
pub fn day_of(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// Whether one of the periods holds at `t`.
pub fn weekly_on(tz: &TimeZone, periods: &[Period], t: i64) -> bool {
    let c = tz.civil(t);
    let today = weekday(c.days());
    let yesterday = (today + 6) % 7;
    let now = c.seconds_of_day();
    periods.iter().any(|p| {
        let from = seconds(&p.from).unwrap_or(0);
        let to = seconds(&p.to).unwrap_or(0);
        let has = |d: u32| p.days.iter().any(|x| day_index(x) == Some(d));
        if from < to {
            has(today) && now >= from && now < to
        } else {
            // Past midnight: from today's start time, or until today's end
            // time when it began yesterday.
            (has(today) && now >= from) || (has(yesterday) && now < to)
        }
    })
}

/// The next instant after `t` at which the periods may change.
pub fn weekly_next(tz: &TimeZone, periods: &[Period], t: i64) -> Option<i64> {
    let day = tz.local_day(t);
    let mut best: Option<i64> = None;
    for p in periods {
        let from = seconds(&p.from).unwrap_or(0);
        let to = seconds(&p.to).unwrap_or(0);
        for d in day..day + 8 {
            for secs in [from, to] {
                let at = if secs >= 86_400 {
                    tz.at_day_time(d + 1, 0)
                } else {
                    tz.at_day_time(d, secs)
                };
                if at > t && best.is_none_or(|b| at < b) {
                    best = Some(at);
                }
            }
        }
    }
    best
}

/// Checks periods as the API takes them; the error names the place under
/// `at` and says what is wrong.
pub fn check_periods(periods: &[Period], at: &str, max: usize) -> Result<(), (String, String)> {
    if periods.is_empty() || periods.len() > max {
        return Err((at.to_owned(), format!("1 to {max} periods")));
    }
    for (i, p) in periods.iter().enumerate() {
        if p.days.is_empty() || !p.days.iter().all(|d| day_index(d).is_some()) {
            return Err((
                format!("{at}/{i}/days"),
                "days as mon, tue, wed, thu, fri, sat, sun".into(),
            ));
        }
        let hh_mm = |s: &str| s.len() == 5;
        let from = seconds(&p.from)
            .filter(|s| *s < 86_400 && hh_mm(&p.from))
            .ok_or_else(|| (format!("{at}/{i}/from"), "a time such as 07:30".to_owned()))?;
        let to = seconds(&p.to)
            .filter(|_| hh_mm(&p.to))
            .ok_or_else(|| (format!("{at}/{i}/to"), "a time such as 22:00".to_owned()))?;
        if from == to {
            return Err((
                format!("{at}/{i}/to"),
                "a period ends at another time than it starts".into(),
            ));
        }
    }
    Ok(())
}

/// Minutes in a week, from Sunday 00:00 as [`day_index`] counts days.
const WEEK_MINUTES: usize = 7 * 1440;
pub const DAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// The minutes of the week the periods hold.
fn week_minutes(periods: &[Period]) -> Vec<bool> {
    let mut on = vec![false; WEEK_MINUTES];
    let mut mark = |from: usize, to: usize| {
        if let Some(s) = on.get_mut(from..to.min(WEEK_MINUTES)) {
            s.fill(true);
        }
    };
    for p in periods {
        let from = (seconds(&p.from).unwrap_or(0) / 60) as usize;
        let to = (seconds(&p.to).unwrap_or(0) / 60) as usize;
        for d in p.days.iter().filter_map(|d| day_index(d)) {
            let base = d as usize * 1440;
            if from < to {
                mark(base + from, base + to);
            } else {
                mark(base + from, base + 1440);
                let next = ((d as usize + 1) % 7) * 1440;
                mark(next, next + to);
            }
        }
    }
    on
}

fn hh_mm(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Periods that hold exactly the minutes of the week that are on: a run
/// into midnight and the next day's from midnight become one period past
/// midnight, and days with the same hours one period.
fn periods_of(on: &[bool]) -> Vec<Period> {
    let mut runs: Vec<(u32, u32, u32)> = Vec::new();
    for d in 0..7u32 {
        let day = on.get(d as usize * 1440..(d as usize + 1) * 1440).unwrap_or(&[]);
        let mut start: Option<u32> = None;
        for (m, v) in day.iter().enumerate() {
            match (*v, start) {
                (true, None) => start = Some(m as u32),
                (false, Some(s)) => {
                    runs.push((d, s, m as u32));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            runs.push((d, s, 1440));
        }
    }
    let mut taken = vec![false; runs.len()];
    let mut joined: Vec<(u32, u32, u32)> = Vec::new();
    for (i, &(d, from, to)) in runs.iter().enumerate() {
        if to != 1440 || from == 0 {
            continue;
        }
        let next = (d + 1) % 7;
        if let Some(j) = runs.iter().position(|r| r.0 == next && r.1 == 0 && r.2 < from) {
            let end = runs.get(j).map_or(0, |r| r.2);
            joined.push((d, from, end));
            for k in [i, j] {
                if let Some(t) = taken.get_mut(k) {
                    *t = true;
                }
            }
        }
    }
    for (i, r) in runs.iter().enumerate() {
        if !taken.get(i).copied().unwrap_or(false) {
            joined.push(*r);
        }
    }
    // Days with the same hours, Monday first.
    let monday_first = |d: u32| (d + 6) % 7;
    let mut same: std::collections::BTreeMap<(u32, u32), Vec<u32>> = std::collections::BTreeMap::new();
    for (d, from, to) in joined {
        same.entry((from, to)).or_default().push(d);
    }
    let mut out: Vec<(u32, u32, Period)> = same
        .into_iter()
        .map(|((from, to), mut days)| {
            days.sort_by_key(|d| monday_first(*d));
            let first = days.first().map_or(0, |d| monday_first(*d));
            let period = Period {
                days: days
                    .iter()
                    .filter_map(|d| DAY_NAMES.get(*d as usize))
                    .map(|s| (*s).to_owned())
                    .collect(),
                from: hh_mm(from),
                to: if to == 1440 { "24:00".into() } else { hh_mm(to) },
            };
            (first, from, period)
        })
        .collect();
    out.sort_by_key(|x| (x.0, x.1));
    out.into_iter().map(|x| x.2).collect()
}

/// The weekly hours two lists of periods hold together, as periods: an
/// empty list stands for every hour of the week, and `None` says that they
/// never meet. A group's hours within a person's own (groups.rs).
pub fn intersect(a: &[Period], b: &[Period]) -> Option<Vec<Period>> {
    if a.is_empty() {
        return Some(b.to_vec());
    }
    if b.is_empty() {
        return Some(a.to_vec());
    }
    let both: Vec<bool> = week_minutes(a)
        .iter()
        .zip(week_minutes(b))
        .map(|(x, y)| *x && y)
        .collect();
    both.iter().any(|v| *v).then(|| periods_of(&both))
}

impl Validity {
    fn first_day(&self) -> Option<i64> {
        self.from.as_deref().and_then(day_of)
    }
    fn last_day(&self) -> Option<i64> {
        self.until.as_deref().and_then(day_of)
    }

    /// Checks a validity as the API takes it, `at` being its place in the
    /// request (`/rights/valid`).
    pub fn check(&self, at: &str) -> Result<(), (String, String)> {
        if !self.group_weekly.is_empty() {
            return Err((
                format!("{at}/group_weekly"),
                "a group's hours are set on the group".into(),
            ));
        }
        if self.from.is_none() && self.until.is_none() && self.weekly.is_empty() {
            return Err((at.to_owned(), "a first day, a last day or weekly hours".into()));
        }
        let date = "a date such as 2026-11-13";
        if self.from.is_some() && self.first_day().is_none() {
            return Err((format!("{at}/from"), date.into()));
        }
        if self.until.is_some() && self.last_day().is_none() {
            return Err((format!("{at}/until"), date.into()));
        }
        if let (Some(f), Some(u)) = (self.first_day(), self.last_day())
            && u < f
        {
            return Err((format!("{at}/until"), "not before the first day".into()));
        }
        if !self.weekly.is_empty() {
            check_periods(&self.weekly, &format!("{at}/weekly"), MAX_PERIODS)?;
        }
        Ok(())
    }

    /// Whether the rights apply at `t`.
    pub fn open_at(&self, tz: &TimeZone, t: i64) -> bool {
        let day = tz.local_day(t);
        if self.first_day().is_some_and(|f| day < f) || self.last_day().is_some_and(|u| day > u) {
            return false;
        }
        (self.weekly.is_empty() || weekly_on(tz, &self.weekly, t))
            && (self.group_weekly.is_empty() || weekly_on(tz, &self.group_weekly, t))
    }

    /// The next instant after `t` at which it may open or close.
    pub fn next_change(&self, tz: &TimeZone, t: i64) -> Option<i64> {
        let day = tz.local_day(t);
        if let Some(f) = self.first_day()
            && day < f
        {
            // Nothing changes before the first day starts.
            return Some(tz.at_day_time(f, 0));
        }
        if self.last_day().is_some_and(|u| day > u) {
            return None;
        }
        let mut c: Vec<i64> = Vec::new();
        if let Some(u) = self.last_day() {
            c.push(tz.at_day_time(u + 1, 0));
        }
        for periods in [&self.weekly, &self.group_weekly] {
            if !periods.is_empty()
                && let Some(w) = weekly_next(tz, periods, t)
            {
                c.push(w);
            }
        }
        c.into_iter().filter(|x| *x > t).min()
    }

    /// The first instant after `t` at which it is `open`, when one is
    /// within the look-ahead.
    fn next_state(&self, tz: &TimeZone, t: i64, open: bool) -> Option<i64> {
        let mut x = t;
        for _ in 0..LOOK_AHEAD {
            let c = self.next_change(tz, x)?;
            if self.open_at(tz, c) == open {
                return Some(c);
            }
            x = c;
        }
        None
    }

    /// When it closes next after `t`.
    pub fn closes_after(&self, tz: &TimeZone, t: i64) -> Option<i64> {
        self.next_state(tz, t, false)
    }

    /// When it opens next after `t`; `None` when it never does again.
    pub fn opens_after(&self, tz: &TimeZone, t: i64) -> Option<i64> {
        self.next_state(tz, t, true)
    }
}

/// How long a waiter sleeps at most before it looks again.
pub const RECHECK_MS: i64 = DAY;

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::{format_rfc3339, parse_rfc3339};

    fn at(s: &str) -> i64 {
        parse_rfc3339(s).unwrap()
    }
    fn tz() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }
    fn weekly(days: &[&str], from: &str, to: &str) -> Validity {
        Validity {
            weekly: vec![Period {
                days: days.iter().map(|d| (*d).to_owned()).collect(),
                from: from.into(),
                to: to.into(),
            }],
            ..Default::default()
        }
    }
    fn show(t: Option<i64>) -> String {
        t.map(format_rfc3339).unwrap_or_default()
    }

    #[test]
    fn the_cleaner_on_tuesdays() {
        let v = weekly(&["tue"], "09:00", "12:00");
        let tz = tz();
        // Tuesday 10 November 2026, GMT (UTC+1).
        assert!(!v.open_at(&tz, at("2026-11-10T08:59:00Z")));
        assert!(v.open_at(&tz, at("2026-11-10T09:00:00Z")));
        assert!(v.open_at(&tz, at("2026-11-10T11:59:59Z")));
        assert!(!v.open_at(&tz, at("2026-11-10T12:00:00Z")));
        assert!(!v.open_at(&tz, at("2026-11-11T10:00:00Z")), "not on Wednesday");
        assert_eq!(
            show(v.closes_after(&tz, at("2026-11-10T10:00:00Z"))),
            "2026-11-10T12:00:00.000Z"
        );
        assert_eq!(
            show(v.opens_after(&tz, at("2026-11-10T12:00:00Z"))),
            "2026-11-17T09:00:00.000Z"
        );
    }

    #[test]
    fn a_period_across_midnight() {
        // Saturdays from 22:00 to 02:00 on Sunday.
        let v = weekly(&["sat"], "22:00", "02:00");
        let tz = tz();
        assert!(v.open_at(&tz, at("2026-11-14T22:30:00Z")), "Saturday 22:30");
        assert!(v.open_at(&tz, at("2026-11-15T01:30:00Z")), "Sunday 01:30");
        assert!(!v.open_at(&tz, at("2026-11-15T02:00:00Z")), "Sunday 02:00");
        assert!(!v.open_at(&tz, at("2026-11-13T22:30:00Z")), "Friday 22:30");
        assert!(!v.open_at(&tz, at("2026-11-15T22:30:00Z")), "Sunday 22:30");
        assert_eq!(
            show(v.closes_after(&tz, at("2026-11-14T23:00:00Z"))),
            "2026-11-15T02:00:00.000Z"
        );
    }

    #[test]
    fn summer_time_changes_the_instants_not_the_hours() {
        let tz = tz();
        // Sunday 25 October 2026: the clocks go back from 02:00 BST to 01:00 GMT.
        let v = weekly(&["sun"], "09:00", "12:00");
        assert_eq!(
            show(v.opens_after(&tz, at("2026-10-24T13:00:00Z"))),
            "2026-10-25T09:00:00.000Z"
        );
        assert_eq!(
            show(v.closes_after(&tz, at("2026-10-25T09:30:00Z"))),
            "2026-10-25T12:00:00.000Z"
        );
        // A night across the change is an hour longer: 22:00 BST to 04:00 GMT.
        let night = weekly(&["sat"], "22:00", "04:00");
        assert!(night.open_at(&tz, at("2026-10-24T21:00:00Z")));
        assert_eq!(
            show(night.closes_after(&tz, at("2026-10-24T21:00:00Z"))),
            "2026-10-25T04:00:00.000Z"
        );
        // Sunday 28 March 2027: the clocks go forward; 09:00 is now 08:00 UTC.
        assert_eq!(
            show(v.opens_after(&tz, at("2027-03-27T13:00:00Z"))),
            "2027-03-28T08:00:00.000Z"
        );
        // A start in the hour that is skipped (01:30) opens when the clocks have moved.
        let skipped = weekly(&["sun"], "01:30", "05:00");
        assert!(!skipped.open_at(&tz, at("2027-03-28T00:59:00Z")), "00:59 GMT");
        assert!(skipped.open_at(&tz, at("2027-03-28T01:00:00Z")), "02:00 BST");
    }

    #[test]
    fn a_guest_from_friday_to_sunday() {
        let tz = tz();
        let v = Validity {
            from: Some("2026-11-13".into()),
            until: Some("2026-11-15".into()),
            ..Default::default()
        };
        assert!(
            !v.open_at(&tz, at("2026-11-12T23:59:59Z")),
            "Thursday 23:59 local"
        );
        assert!(v.open_at(&tz, at("2026-11-13T00:00:00Z")), "Friday 00:00 local");
        assert!(v.open_at(&tz, at("2026-11-15T23:59:59Z")), "Sunday 23:59 local");
        assert!(!v.open_at(&tz, at("2026-11-16T00:00:00Z")), "Monday");
        assert_eq!(
            show(v.closes_after(&tz, at("2026-11-13T13:00:00Z"))),
            "2026-11-16T00:00:00.000Z"
        );
        assert_eq!(
            show(v.opens_after(&tz, at("2026-11-10T13:00:00Z"))),
            "2026-11-13T00:00:00.000Z"
        );
        assert_eq!(
            v.opens_after(&tz, at("2026-11-16T13:00:00Z")),
            None,
            "never again"
        );
        // Days and hours together: the evenings of those days.
        let evenings = Validity {
            weekly: weekly(&["fri", "sat", "sun"], "18:00", "23:00").weekly,
            ..v.clone()
        };
        assert!(evenings.open_at(&tz, at("2026-11-13T18:30:00Z")));
        assert!(
            !evenings.open_at(&tz, at("2026-11-20T18:30:00Z")),
            "the next Friday is past the last day"
        );
        assert_eq!(evenings.opens_after(&tz, at("2026-11-15T23:30:00Z")), None);
    }

    #[test]
    fn checks_what_the_api_takes() {
        assert!(weekly(&["tue"], "09:00", "12:00").check("/v").is_ok());
        assert!(weekly(&["tue"], "22:00", "24:00").check("/v").is_ok());
        assert_eq!(Validity::default().check("/v").unwrap_err().0, "/v");
        assert_eq!(
            weekly(&["tue"], "9:00", "12:00").check("/v").unwrap_err().0,
            "/v/weekly/0/from"
        );
        assert_eq!(
            weekly(&["tue"], "24:00", "12:00").check("/v").unwrap_err().0,
            "/v/weekly/0/from"
        );
        assert_eq!(
            weekly(&["tue"], "09:00", "09:00").check("/v").unwrap_err().0,
            "/v/weekly/0/to"
        );
        assert_eq!(
            weekly(&["tues"], "09:00", "12:00").check("/v").unwrap_err().0,
            "/v/weekly/0/days"
        );
        let mut many = weekly(&["mon"], "09:00", "10:00");
        many.weekly = vec![many.weekly[0].clone(); MAX_PERIODS + 1];
        assert_eq!(many.check("/v").unwrap_err().0, "/v/weekly");
        let back = Validity {
            from: Some("2026-11-15".into()),
            until: Some("2026-11-13".into()),
            ..Default::default()
        };
        assert_eq!(back.check("/v").unwrap_err().0, "/v/until");
        let bad = Validity {
            from: Some("2026-02-30".into()),
            ..Default::default()
        };
        assert_eq!(bad.check("/v").unwrap_err().0, "/v/from");
        assert_eq!(day_of("2026-11-13"), Some(days_from_civil(2026, 11, 13)));
    }
}
