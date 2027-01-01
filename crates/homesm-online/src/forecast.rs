//! The weather at an event's place and time (`weather.forecast`,
//! docs/modules/online.md, "The weather at an event's place"): MET
//! Norway's Locationforecast for a point the core rounded to two decimals,
//! the same request the home's forecast makes, read with the same
//! [`met::parse`]. What MET answers is kept in memory only, as the steps of
//! the forecast and nothing else, for at most [`MAX_POINTS`] points, the
//! one used longest ago let go first; never written to any file.

use std::collections::HashMap;

use homesm_base::time::{DAY, HOUR};
use homesm_protocol::{ForecastPoint, WeatherForecast};

use crate::met;

/// Points kept, at most.
pub const MAX_POINTS: usize = 32;
/// The longest a request may wait for MET's answer, in its turn included:
/// the core waits 5 s for the module.
pub const FETCH_MS: i64 = 4_000;
/// Requests waiting for MET's answers, at most: as many as the module's
/// queue of requests holds.
pub const MAX_WAITING: usize = 16;
/// How far ahead the steps of one answer are kept: what may be asked for.
pub const AHEAD: i64 = 10 * DAY;

/// A point rounded to two decimals, in hundredths of a degree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    lat: i32,
    lon: i32,
}

impl Key {
    /// The point of a request the kit has checked: within the earth, with
    /// at most two decimals.
    pub fn of(latitude: f64, longitude: f64) -> Key {
        let hundredths = |x: f64| (x * 100.0).round().clamp(-18_000.0, 18_000.0) as i32;
        Key {
            lat: hundredths(latitude),
            lon: hundredths(longitude),
        }
    }

    /// The query MET is asked with: `lat=51.51&lon=-0.13`.
    pub fn query(&self) -> String {
        format!(
            "lat={:.2}&lon={:.2}",
            f64::from(self.lat) / 100.0,
            f64::from(self.lon) / 100.0
        )
    }
}

/// One step of a forecast: from `starts` to `ends`, its weather, the
/// temperature and the wind at its start, its precipitation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub starts: i64,
    pub ends: i64,
    pub cond: met::Cond,
    pub temp: Option<f32>,
    pub mm: Option<f32>,
    pub wind: Option<f32>,
}

/// The forecast's steps from MET's points, up to `until`: an hour where
/// the next point is an hour on (its next hour's weather and amount), else
/// six hours (where the forecast steps by six), never past the next point.
/// A point without a period's weather (MET's last) is no step.
pub fn steps(points: &[met::Point], until: i64) -> Vec<Step> {
    let mut out = Vec::new();
    for (i, p) in points.iter().enumerate() {
        if p.t >= until {
            break;
        }
        let next = points.get(i + 1).map(|n| n.t);
        let hourly = next == Some(p.t + HOUR);
        let (period, len) = match (p.p1, p.p6) {
            (Some(a), _) if hourly => (a, HOUR),
            (_, Some(b)) => (b, 6 * HOUR),
            (Some(a), None) => (a, HOUR),
            (None, None) => continue,
        };
        let Some(cond) = period.cond else { continue };
        out.push(Step {
            starts: p.t,
            ends: next.map_or(p.t + len, |n| n.min(p.t + len)),
            cond,
            temp: p.temp,
            mm: period.mm,
            wind: p.wind,
        });
    }
    out
}

fn tenth(v: Option<f32>) -> Option<f64> {
    v.map(|x| (f64::from(x) * 10.0).round() / 10.0)
}

/// The answer for a span: the steps that overlap it, and when the forecast
/// ends (`from` when it has no step).
pub fn answer(steps: &[Step], from: i64, to: i64) -> WeatherForecast {
    let points = steps
        .iter()
        .filter(|s| s.ends > from && s.starts < to)
        .take(WeatherForecast::MAX_POINTS)
        .map(|s| {
            ForecastPoint::new(s.starts, s.ends, s.cond.as_str())
                .temperature(tenth(s.temp))
                .precipitation(tenth(s.mm))
                .wind_speed(tenth(s.wind))
        })
        .collect();
    WeatherForecast::new(points, steps.last().map_or(from, |s| s.ends))
}

/// What is kept of a point: its steps, until when MET's answer holds
/// (`Expires`), its `Last-Modified`.
#[derive(Debug, Clone)]
pub struct Entry {
    pub steps: Vec<Step>,
    pub fresh_until: i64,
    pub last_modified: Option<String>,
    used: u64,
}

impl Entry {
    pub fn new(steps: Vec<Step>, fresh_until: i64, last_modified: Option<String>) -> Entry {
        Entry {
            steps,
            fresh_until,
            last_modified,
            used: 0,
        }
    }
}

/// The points kept, in memory only.
#[derive(Debug, Default)]
pub struct Cache {
    entries: HashMap<Key, Entry>,
    clock: u64,
}

impl Cache {
    /// A point's entry, now the one used last.
    pub fn get(&mut self, key: Key) -> Option<&mut Entry> {
        self.clock += 1;
        let clock = self.clock;
        let e = self.entries.get_mut(&key)?;
        e.used = clock;
        Some(e)
    }

    /// Keeps a point's entry; with [`MAX_POINTS`] kept, the one used
    /// longest ago goes first.
    pub fn put(&mut self, key: Key, mut entry: Entry) {
        self.clock += 1;
        entry.used = self.clock;
        if !self.entries.contains_key(&key)
            && self.entries.len() >= MAX_POINTS
            && let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| *k)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, entry);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries = HashMap::new();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const T0: i64 = 1_795_000_000_000 - 1_795_000_000_000 % HOUR;

    fn point(t: i64, p1: bool, p6: bool) -> met::Point {
        let period = |c, mm| {
            Some(met::Period {
                cond: Some(c),
                mm: Some(mm),
            })
        };
        met::Point {
            t,
            temp: Some(8.25),
            hum: None,
            wind: Some(3.0),
            dir: None,
            pres: None,
            cloud: None,
            p1: if p1 { period(met::Cond::Rain, 1.5) } else { None },
            p6: if p6 { period(met::Cond::Snow, 4.0) } else { None },
            c12: None,
        }
    }

    #[test]
    fn hours_then_six_hours() {
        let mut pts: Vec<met::Point> = (0..3).map(|h| point(T0 + h * HOUR, true, true)).collect();
        pts.push(point(T0 + 3 * HOUR, false, true));
        pts.push(point(T0 + 9 * HOUR, false, false));
        let s = steps(&pts, T0 + AHEAD);
        assert_eq!(s.len(), 4, "the last point has no period: {s:?}");
        assert_eq!((s[0].ends - s[0].starts, s[0].cond), (HOUR, met::Cond::Rain));
        // The hour before the six-hourly ones is still an hour.
        assert_eq!((s[2].ends - s[2].starts, s[2].mm), (HOUR, Some(1.5)));
        assert_eq!((s[3].ends - s[3].starts, s[3].cond), (6 * HOUR, met::Cond::Snow));
        // Held no further than asked.
        assert_eq!(steps(&pts, T0 + 2 * HOUR).len(), 2);
        let a = answer(&s, T0 + HOUR + 1, T0 + 4 * HOUR);
        assert_eq!(a.points.len(), 3);
        assert_eq!(a.points[0].temperature, Some(8.3));
        assert_eq!(a.until, homesm_base::time::format_rfc3339(T0 + 9 * HOUR));
        assert!(answer(&[], T0, T0 + HOUR).points.is_empty());
    }

    #[test]
    fn the_point_used_longest_ago_goes_first() {
        let mut c = Cache::default();
        for i in 0..MAX_POINTS as i32 {
            c.put(Key { lat: i, lon: 0 }, Entry::new(Vec::new(), 0, None));
        }
        assert!(c.get(Key { lat: 0, lon: 0 }).is_some());
        c.put(Key { lat: 99, lon: 0 }, Entry::new(Vec::new(), 0, None));
        assert_eq!(c.len(), MAX_POINTS);
        assert!(c.get(Key { lat: 0, lon: 0 }).is_some(), "used again, so kept");
        assert!(c.get(Key { lat: 1, lon: 0 }).is_none(), "used longest ago");
        assert_eq!(Key::of(51.51, -0.13).query(), "lat=51.51&lon=-0.13");
    }
}
