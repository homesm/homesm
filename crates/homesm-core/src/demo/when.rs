//! The days and times a demo's story is written in: counted from the day the
//! demo starts, in the home's time zone, so that the story is as old
//! tomorrow as it is today. A moment's `at` ([`At`]), and the dates and
//! instants in a request's body ([`written`]).

use homesm_base::time::{DAY, HOUR, MINUTE, civil_from_days, format_rfc3339, weekday};
use homesm_base::tz::TimeZone;

/// How far back the oldest things of a story are: its people, rooms and
/// devices (`first`, `setup`).
pub const SETUP_DAYS: i64 = 120;
/// The time of day of `first` and `setup`, in the home's time.
const SETUP_AT: i64 = 10 * 60;
/// How far a day of a story is from today at most.
const MAX_DAYS: i64 = 400;

/// A day, counted from today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    /// So many days from today: 0 today, -12 twelve days ago.
    From(i64),
    /// The latest such weekday before today (`next` false) or the first
    /// after it, never today, moved by `days`.
    Weekday { next: bool, wday: u32, days: i64 },
}

impl Day {
    /// The day's number (days since 1970) when today is `today`.
    pub fn number(self, today: i64) -> i64 {
        match self {
            Day::From(n) => today + n,
            Day::Weekday { next, wday, days } => {
                let now = i64::from(weekday(today));
                let to = (i64::from(wday) - now).rem_euclid(7);
                let first = if next {
                    if to == 0 { 7 } else { to }
                } else if to == 0 {
                    -7
                } else {
                    to - 7
                };
                today + first + days
            }
        }
    }
}

/// When a moment of a story is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// Before the simulated devices arrive: homes and rooms.
    First,
    /// The oldest moment after them.
    Setup,
    /// When the demo starts.
    Now,
    /// So many milliseconds before that.
    Ago(i64),
    /// A day at a time, in minutes since midnight.
    On(Day, i64),
}

impl At {
    /// The instant, when the demo starts at `now`.
    pub fn instant(self, tz: &TimeZone, now: i64) -> i64 {
        match self {
            At::First | At::Setup => at_minute(tz, tz.local_day(now) - SETUP_DAYS, SETUP_AT),
            At::Now => now,
            At::Ago(ms) => now - ms,
            At::On(day, minute) => at_minute(tz, day.number(tz.local_day(now)), minute),
        }
    }

    /// Whether it may not have come when the demo starts: whatever is today
    /// or could be later.
    pub fn may_be_left_out(self) -> bool {
        match self {
            At::On(Day::From(n), _) => n >= 0,
            // The latest such weekday is one to seven days ago.
            At::On(Day::Weekday { next, days, .. }, _) => next || days >= 1,
            _ => false,
        }
    }
}

fn at_minute(tz: &TimeZone, day: i64, minute: i64) -> i64 {
    tz.at_day_time(day, u32::try_from(minute * 60).unwrap_or(0))
}

/// Reads a moment's `at`: `first`, `setup`, `now`, `-3h`, `-20m`, `-1h30m`,
/// `-12d 14:10`, `-0d 07:10`, `last fri 21:00`, `last sat-2w+1d 11:00`.
pub fn at(s: &str) -> Result<At, String> {
    match s {
        "first" => return Ok(At::First),
        "setup" => return Ok(At::Setup),
        "now" => return Ok(At::Now),
        _ => {}
    }
    if let Some(ms) = ago(s) {
        return Ok(At::Ago(ms));
    }
    let (day, time) = s.rsplit_once(' ').ok_or_else(|| unknown_at(s))?;
    let minute = minutes(time).ok_or_else(|| unknown_at(s))?;
    let day = day_of(day).ok_or_else(|| unknown_at(s))?;
    Ok(At::On(day, minute))
}

fn unknown_at(s: &str) -> String {
    format!(
        "{s:?} is no time of a story: first, setup, now, -3h, -20m, \"-12d 14:10\", \"-0d 07:10\", \"last fri 21:00\" or \"last sat-2w+1d 11:00\""
    )
}

/// `-3h`, `-20m`, `-1h30m`: how long ago, in milliseconds.
fn ago(s: &str) -> Option<i64> {
    let mut rest = s.strip_prefix('-')?;
    let mut total = 0;
    for (unit, ms) in [('h', HOUR), ('m', MINUTE)] {
        if let Some(i) = rest.find(unit) {
            let n: i64 = digits(rest.get(..i)?)?;
            total += n.checked_mul(ms)?;
            rest = rest.get(i + 1..)?;
        }
    }
    (rest.is_empty() && total > 0 && total <= MAX_DAYS * DAY).then_some(total)
}

fn digits(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Minutes of the day of `HH:MM`.
pub fn minutes(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (digits(h)?, digits(m)?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// A day: `-12d`, `+5d`, `+5`, `-0d`, `last fri`, `next sat+1w+1d`.
pub fn day_of(s: &str) -> Option<Day> {
    for (word, next) in [("last ", false), ("next ", true)] {
        let Some(rest) = s.strip_prefix(word) else {
            continue;
        };
        let wday = crate::hours::day_index(rest.get(..3)?)?;
        let days = moved(rest.get(3..)?)?;
        return (days.abs() <= MAX_DAYS).then_some(Day::Weekday { next, wday, days });
    }
    let n = s.strip_suffix('d').unwrap_or(s);
    let (sign, n) = match n.as_bytes().first()? {
        b'-' => (-1, n.get(1..)?),
        b'+' => (1, n.get(1..)?),
        _ => return None,
    };
    let n = digits(n)?;
    (n <= MAX_DAYS).then_some(Day::From(sign * n))
}

/// Any mix of `±Nw` and `±Nd` after a weekday, in days; none is 0.
fn moved(mut s: &str) -> Option<i64> {
    let mut days = 0;
    while !s.is_empty() {
        let sign = match s.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let end = s.find(['w', 'd'])?;
        let n = digits(s.get(1..end)?)?;
        let unit = if s.as_bytes().get(end) == Some(&b'w') {
            7
        } else {
            1
        };
        days += sign * n * unit;
        s = s.get(end + 1..)?;
    }
    Some(days)
}

/// What a text of a body that begins with `@day:` or `@at:` stands for when
/// the demo starts at `now`: a date (`2027-01-04`), an instant
/// (`2027-01-04T13:45:00.000Z`). `None` for any other text.
pub fn written(s: &str, tz: &TimeZone, now: i64) -> Option<Result<String, String>> {
    let today = tz.local_day(now);
    if let Some(d) = s.strip_prefix("@day:") {
        // `@day:+5-7y`: that day seven years earlier, for a birthday.
        let (d, years) = match d.strip_suffix('y').and_then(|x| Some((x, x.rfind(['+', '-'])?))) {
            Some((x, i)) => match (x.get(..i), x.get(i + 1..).and_then(digits)) {
                (Some(day), Some(n)) if n <= 120 => {
                    (day, if x.as_bytes().get(i) == Some(&b'-') { -n } else { n })
                }
                _ => return Some(Err(unknown_day(s))),
            },
            None => (d, 0),
        };
        let Some(day) = day_of(d) else {
            return Some(Err(unknown_day(s)));
        };
        let (y, m, day) = civil_from_days(day.number(today));
        let y = y + years;
        let day = day.min(homesm_base::time::days_in_month(y, m));
        return Some(Ok(format!("{y:04}-{m:02}-{day:02}")));
    }
    let t = s.strip_prefix("@at:")?;
    if let Some(ms) = ago(t) {
        return Some(Ok(format_rfc3339(now - ms)));
    }
    let got = t
        .rsplit_once(' ')
        .and_then(|(d, hhmm)| Some(at_minute(tz, day_of(d)?.number(today), minutes(hhmm)?)));
    Some(got.map(format_rfc3339).ok_or_else(|| {
        format!(
            "{s:?} is no instant of a story: \"@at:+0 14:45\", \"@at:next sat+1w 15:00\", \"@at:last sun 18:00\" or \"@at:-20m\""
        )
    }))
}

fn unknown_day(s: &str) -> String {
    format!(
        "{s:?} is no day of a story: \"@day:+5\", \"@day:-3\", \"@day:next sat\", \"@day:last sun-2w+1d\" or \"@day:+5-7y\""
    )
}

/// A stretch of a year both of whose ends count, over New Year when the end
/// comes before the start: the months of a moment, the school holidays.
pub fn within<T: PartialOrd>(from: &T, to: &T, x: &T) -> bool {
    if from <= to {
        from <= x && x <= to
    } else {
        x >= from || x <= to
    }
}

/// Reads `11..03`, the first and the last month of a stretch, or one month.
pub fn months(s: &str) -> Result<(u32, u32), String> {
    let (a, b) = s.split_once("..").unwrap_or((s, s));
    month(a).zip(month(b)).ok_or_else(|| {
        format!("{s:?} are no months: \"11..03\", the first and the last, both counted, or one: \"07\"")
    })
}

fn month(s: &str) -> Option<u32> {
    if s.len() != 2 {
        return None;
    }
    u32::try_from(digits(s)?).ok().filter(|m| (1..=12).contains(m))
}

/// Reads `06-25`: a month and a day of it.
pub fn month_day(s: &str) -> Option<(u32, u32)> {
    let (m, d) = s.split_once('-')?;
    let m = month(m)?;
    if d.len() != 2 {
        return None;
    }
    // 29 February stands for the last day of February in any other year.
    let d = u32::try_from(digits(d)?).ok()?;
    (d >= 1 && d <= homesm_base::time::days_in_month(2024, m)).then_some((m, d))
}

#[cfg(test)]
mod tests {
    use homesm_base::time::{days_from_civil, parse_rfc3339};

    use super::*;

    /// Wednesday 30 December 2026, 11:30 in New York.
    fn now() -> (TimeZone, i64) {
        (
            TimeZone::named("America/New_York").unwrap(),
            parse_rfc3339("2026-12-30T16:30:00Z").unwrap(),
        )
    }

    fn show(s: &str) -> String {
        let (tz, now) = now();
        let c = tz.civil(at(s).unwrap().instant(&tz, now));
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            c.year, c.month, c.day, c.hour, c.minute
        )
    }

    #[test]
    fn moments() {
        for (s, is) in [
            ("setup", "2026-09-01 10:00"),
            ("first", "2026-09-01 10:00"),
            ("now", "2026-12-30 11:30"),
            ("-12d 14:10", "2026-12-18 14:10"),
            ("-0d 07:10", "2026-12-30 07:10"),
            ("-3h", "2026-12-30 08:30"),
            ("-20m", "2026-12-30 11:10"),
            ("-1h30m", "2026-12-30 10:00"),
            // The latest Friday before today; never today, a Wednesday.
            ("last fri 21:00", "2026-12-25 21:00"),
            ("last wed 21:00", "2026-12-23 21:00"),
            ("last thu-3w 09:05", "2026-12-03 09:05"),
            ("last sat-2w+1d 11:00", "2026-12-13 11:00"),
            ("last tue+1d 09:00", "2026-12-30 09:00"),
        ] {
            assert_eq!(show(s), is, "{s}");
        }
        for bad in [
            "",
            "yesterday",
            "-12d",
            "-12 14:10x",
            "12d 14:10",
            "-12d 24:00",
            "-12d 9:05",
            "last fri",
            "last friday 21:00",
            "last fri-3 09:00",
            "-h",
            "-0m",
            "sat+1 10:00",
            "-999d 10:00",
        ] {
            assert!(at(bad).is_err(), "{bad}");
        }
        for (s, may) in [
            ("-0d 07:10", true),
            ("-1d 07:10", false),
            ("last tue+1d 09:00", true),
            ("last tue 09:00", false),
            ("next sat-1w 09:00", true),
            ("setup", false),
            ("now", false),
            ("-3h", false),
        ] {
            assert_eq!(at(s).unwrap().may_be_left_out(), may, "{s}");
        }
    }

    #[test]
    fn dates_of_a_body() {
        let (tz, now) = now();
        for (s, is) in [
            ("@day:+5", "2027-01-04"),
            ("@day:-3", "2026-12-27"),
            ("@day:+0", "2026-12-30"),
            ("@day:next sat", "2027-01-02"),
            ("@day:next wed", "2027-01-06"),
            ("@day:last sun", "2026-12-27"),
            ("@day:next sat+1w+1d", "2027-01-10"),
            ("@day:+5-7y", "2020-01-04"),
            ("@day:next sat-7y", "2020-01-02"),
            ("@at:+0 14:45", "2026-12-30T19:45:00.000Z"),
            ("@at:last sun 18:00", "2026-12-27T23:00:00.000Z"),
            ("@at:next sat+1w 15:00", "2027-01-09T20:00:00.000Z"),
            ("@at:-20m", "2026-12-30T16:10:00.000Z"),
            // Summer time is the day's own.
            ("@at:-150d 12:00", "2026-08-02T16:00:00.000Z"),
        ] {
            assert_eq!(written(s, &tz, now).unwrap().unwrap(), is, "{s}");
        }
        assert!(written("Milk", &tz, now).is_none());
        assert!(written("@home", &tz, now).is_none());
        for bad in ["@day:sat+1", "@day:", "@at:+0", "@at:next sat", "@day:+5-y"] {
            assert!(written(bad, &tz, now).unwrap().is_err(), "{bad}");
        }
    }

    #[test]
    fn weekdays_are_never_today() {
        for today in days_from_civil(2026, 12, 28)..days_from_civil(2027, 1, 5) {
            for wday in 0..7 {
                for next in [false, true] {
                    let d = Day::Weekday { next, wday, days: 0 }.number(today);
                    assert_eq!(weekday(d), wday);
                    assert!(if next {
                        (1..=7).contains(&(d - today))
                    } else {
                        (1..=7).contains(&(today - d))
                    });
                }
            }
        }
    }

    #[test]
    fn stretches_of_a_year() {
        assert_eq!(months("11..03"), Ok((11, 3)));
        assert_eq!(months("07"), Ok((7, 7)));
        assert!(months("7").is_err() && months("").is_err() && months("07..").is_err());
        assert!(months("11-03").is_err() && months("13..02").is_err() && months("1..2").is_err());
        let winter = |m: u32| within(&11, &3, &m);
        assert!(winter(11) && winter(12) && winter(1) && winter(3) && !winter(4) && !winter(10));
        assert!(within(&6, &8, &6) && within(&6, &8, &8) && !within(&6, &8, &9));
        assert_eq!(month_day("06-25"), Some((6, 25)));
        assert_eq!(month_day("02-29"), Some((2, 29)));
        assert_eq!(month_day("02-30"), None);
        assert_eq!(month_day("6-25"), None);
    }
}
