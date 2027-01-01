//! Forecast.Solar's public estimate (no key): what a set of panels is
//! expected to produce today and tomorrow, and the values of a solar
//! forecast's parts (now, the hours ahead, today, tomorrow) at a given
//! moment.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_base::time::{HOUR, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// The largest answer taken (an estimate is about 3 KiB).
pub const BODY_LIMIT: usize = 64 * 1024;
/// Points kept, at most (two days have about 30).
pub const MAX_POINTS: usize = 200;
pub const CAPABILITY: &str = "solar_forecast";
pub const NOW_VALUES: &[&str] = &["power"];
pub const TODAY_VALUES: &[&str] = &["energy", "energy_remaining", "peak_power", "peak_at"];
pub const TOMORROW_VALUES: &[&str] = &["energy", "peak_power", "peak_at"];
pub const HOUR_VALUES: &[&str] = &["power", "starts"];
/// Hours ahead, each a part: the estimate reaches the end of tomorrow,
/// at most 48 hours from now.
pub const HOURS: u32 = 48;

/// A point of the estimate: its time, the power expected then, and the
/// energy expected from the day's start to then.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub t: i64,
    pub w: f32,
    pub wh: f32,
}

/// What is kept of one estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Forecast {
    /// The panels' time zone, as Forecast.Solar names it; its dates are local.
    pub tz: String,
    pub points: Vec<Point>,
    /// Energy expected per local day (days since 1970).
    pub days: Vec<(i64, f32)>,
}

#[derive(Deserialize)]
struct Doc {
    result: Option<Res>,
    message: Option<Msg>,
}
#[derive(Deserialize)]
struct Res {
    #[serde(default)]
    watts: BTreeMap<String, f64>,
    #[serde(default)]
    watt_hours: BTreeMap<String, f64>,
    #[serde(default)]
    watt_hours_day: BTreeMap<String, f64>,
}
#[derive(Deserialize)]
struct Msg {
    text: Option<String>,
    info: Option<Info>,
}
#[derive(Deserialize)]
struct Info {
    timezone: Option<String>,
}

/// The address of an estimate. `direction` is the compass direction the
/// panels face (180 south); Forecast.Solar counts from south (-90 east).
pub fn path(latitude: f64, longitude: f64, tilt: u32, direction: u32, kwp: f64) -> String {
    let azimuth = direction as i64 - 180;
    let kwp = (kwp * 1000.0).round() / 1000.0;
    format!("/estimate/{latitude:.3}/{longitude:.3}/{tilt}/{azimuth}/{kwp}?time=utc")
}

/// The text Forecast.Solar gives with an answer that is not an estimate.
pub fn message(body: &[u8]) -> Option<String> {
    let doc: Doc = serde_json::from_slice(body).ok()?;
    doc.message?
        .text
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(200).collect())
}

fn date_days(s: &str) -> Option<i64> {
    let mut it = s.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    ((0..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d))
        .then(|| homesm_base::time::days_from_civil(y, m, d))
}

pub fn parse(body: &[u8]) -> Result<Forecast, String> {
    let doc: Doc = serde_json::from_slice(body).map_err(|e| format!("the estimate cannot be read: {e}"))?;
    let res = doc.result.ok_or("the answer holds no estimate")?;
    let tz = doc
        .message
        .and_then(|m| m.info)
        .and_then(|i| i.timezone)
        .filter(|z| TimeZone::named(z).is_some())
        .unwrap_or_else(|| "UTC".into());
    let mut points: Vec<Point> = res
        .watts
        .iter()
        .filter_map(|(k, w)| {
            let t = parse_rfc3339(k)?;
            let wh = res.watt_hours.get(k).copied().unwrap_or(0.0);
            (w.is_finite() && wh.is_finite()).then_some(Point {
                t,
                w: w.max(0.0) as f32,
                wh: wh.max(0.0) as f32,
            })
        })
        .collect();
    points.sort_by_key(|p| p.t);
    points.truncate(MAX_POINTS);
    let days: Vec<(i64, f32)> = res
        .watt_hours_day
        .iter()
        .filter_map(|(k, v)| Some((date_days(k)?, v.max(0.0) as f32)))
        .take(16)
        .collect();
    if points.is_empty() || days.is_empty() {
        return Err("the estimate is empty".into());
    }
    Ok(Forecast { tz, points, days })
}

pub type Value = (String, &'static str, Option<Data>);

/// The parts, in order, with their labels and the optional values each has.
pub fn parts() -> Vec<(String, String, &'static [&'static str])> {
    let mut out = vec![("now".to_owned(), "Now".to_owned(), NOW_VALUES)];
    for k in 1..=HOURS {
        let label = if k == 1 {
            "In 1 hour".to_owned()
        } else {
            format!("In {k} hours")
        };
        out.push((format!("hour_{k}"), label, HOUR_VALUES));
    }
    out.push(("today".to_owned(), "Today".to_owned(), TODAY_VALUES));
    out.push(("tomorrow".to_owned(), "Tomorrow".to_owned(), TOMORROW_VALUES));
    out
}

fn zone(f: &Forecast) -> TimeZone {
    TimeZone::named(&f.tz).unwrap_or_else(TimeZone::utc)
}

/// Every value of every part at `now`.
pub fn values(f: &Forecast, now: i64) -> Vec<Value> {
    let zone = zone(f);
    let tz = &zone;
    let today = tz.local_day(now);
    let energy = |day: i64| f.days.iter().find(|(d, _)| *d == day).map(|(_, e)| *e);
    let on = |day: i64| f.points.iter().filter(move |p| tz.local_day(p.t) == day);
    let peak = |day: i64| on(day).copied().reduce(|a, b| if b.w > a.w { b } else { a });
    let so_far = on(today).rfind(|p| p.t <= now).copied();
    let num = |v: f32| Some(Data::Number(v.round() as f64));
    let mut out: Vec<Value> = Vec::new();
    // Before sunrise and after sunset of a day the estimate covers, nothing is expected.
    let power = energy(today).map(|_| so_far.map_or(0.0, |p| p.w));
    out.push(("now".into(), "power", power.and_then(num)));
    // An hour: the mean of the estimate's points in it; none in a day the
    // estimate covers is night, nothing expected.
    let t0 = now.div_euclid(HOUR) * HOUR;
    for k in 1..=HOURS {
        let start = t0 + i64::from(k) * HOUR;
        let covered = energy(tz.local_day(start)).is_some();
        let points: Vec<f32> = f
            .points
            .iter()
            .filter(|p| p.t >= start && p.t < start + HOUR)
            .map(|p| p.w)
            .collect();
        let mean = (!points.is_empty()).then(|| points.iter().sum::<f32>() / points.len() as f32);
        let part = format!("hour_{k}");
        out.push((
            part.clone(),
            "power",
            covered.then(|| mean.unwrap_or(0.0)).and_then(num),
        ));
        out.push((part, "starts", covered.then(|| Data::Text(format_rfc3339(start)))));
    }
    let e = energy(today);
    for (part, day, list) in [
        ("today", today, TODAY_VALUES),
        ("tomorrow", today + 1, TOMORROW_VALUES),
    ] {
        let e_day = energy(day);
        let pk = peak(day);
        for v in list {
            let d = match *v {
                "energy" => e_day.and_then(num),
                "energy_remaining" => e.and_then(|e| num((e - so_far.map_or(0.0, |p| p.wh)).max(0.0))),
                "peak_power" => e_day.and(pk).and_then(|p| num(p.w)),
                "peak_at" => e_day.and(pk).map(|p| Data::Text(format_rfc3339(p.t))),
                _ => None,
            };
            out.push((part.to_owned(), *v, d));
        }
    }
    out
}

/// When the values change next: at the next point of the estimate, the
/// next full hour (the hours move on) or local midnight, whichever is first.
pub fn next_change(f: &Forecast, now: i64) -> i64 {
    let tz = zone(f);
    let midnight = tz.at_day_time(tz.local_day(now) + 1, 0);
    let hour = (now.div_euclid(HOUR) + 1) * HOUR;
    f.points
        .iter()
        .map(|p| p.t)
        .find(|t| *t > now)
        .map_or(midnight, |t| t.min(midnight))
        .min(hour)
}

/// Whether the estimate covers today.
pub fn covers(f: &Forecast, now: i64) -> bool {
    let today = zone(f).local_day(now);
    f.days.iter().any(|(d, _)| *d == today)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    // The shape Forecast.Solar answers in with ?time=utc (2026-11-07).
    const SAMPLE: &str = r#"{"result":{
      "watts":{"2026-11-07T06:51:10+00:00":0,"2026-11-07T07:00:00+00:00":122,"2026-11-07T11:00:00+00:00":741,
               "2026-11-07T12:00:00+00:00":738,"2026-11-07T16:40:07+00:00":0,
               "2026-11-08T06:52:36+00:00":0,"2026-11-08T12:00:00+00:00":1741,"2026-11-08T16:38:49+00:00":0},
      "watt_hours_period":{},
      "watt_hours":{"2026-11-07T06:51:10+00:00":0,"2026-11-07T07:00:00+00:00":9,"2026-11-07T11:00:00+00:00":1288,
               "2026-11-07T12:00:00+00:00":1996,"2026-11-07T16:40:07+00:00":4801,
               "2026-11-08T06:52:36+00:00":0,"2026-11-08T12:00:00+00:00":4498,"2026-11-08T16:38:49+00:00":9269},
      "watt_hours_day":{"2026-11-07":4801,"2026-11-08":9269}},
      "message":{"code":0,"type":"success","text":"","info":{"latitude":51.5169,"longitude":-0.1342,"distance":0.02,
        "place":"A street, a town","timezone":"Europe/London"},"ratelimit":{"period":3600,"limit":12,"remaining":11}}}"#;

    fn get<'a>(v: &'a [Value], part: &str, value: &str) -> Option<&'a Data> {
        v.iter()
            .find(|(p, x, _)| *p == part && *x == value)
            .and_then(|(_, _, d)| d.as_ref())
    }

    #[test]
    fn an_estimate_becomes_parts() {
        let f = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(f.tz, "Europe/London");
        assert_eq!(f.points.len(), 8);
        let now = parse_rfc3339("2026-11-07T11:30:00Z").unwrap();
        let v = values(&f, now);
        assert_eq!(get(&v, "now", "power"), Some(&Data::Number(741.0)));
        assert_eq!(get(&v, "today", "energy"), Some(&Data::Number(4801.0)));
        assert_eq!(get(&v, "today", "energy_remaining"), Some(&Data::Number(3513.0)));
        assert_eq!(get(&v, "today", "peak_power"), Some(&Data::Number(741.0)));
        assert_eq!(
            get(&v, "today", "peak_at"),
            Some(&Data::Text("2026-11-07T11:00:00.000Z".into()))
        );
        assert_eq!(get(&v, "tomorrow", "energy"), Some(&Data::Number(9269.0)));
        assert_eq!(get(&v, "tomorrow", "peak_power"), Some(&Data::Number(1741.0)));
        assert_eq!(
            next_change(&f, now),
            parse_rfc3339("2026-11-07T12:00:00Z").unwrap()
        );
        // The hours: 11:00 has its point; 15:00 only the sunset's point
        // (0 W, at 15:40); at night nothing is expected; the day after
        // tomorrow is not covered.
        assert_eq!(get(&v, "hour_1", "power"), Some(&Data::Number(738.0)));
        assert_eq!(
            get(&v, "hour_1", "starts"),
            Some(&Data::Text("2026-11-07T12:00:00.000Z".into()))
        );
        assert_eq!(get(&v, "hour_5", "power"), Some(&Data::Number(0.0)));
        assert_eq!(
            get(&v, "hour_25", "power"),
            Some(&Data::Number(1741.0)),
            "tomorrow 11:00"
        );
        assert_eq!(
            get(&v, "hour_40", "power"),
            None,
            "2026-11-09 is not in the estimate"
        );
        assert_eq!(get(&v, "hour_40", "starts"), None);
        assert_eq!(
            v.len(),
            1 + 2 * HOURS as usize + TODAY_VALUES.len() + TOMORROW_VALUES.len()
        );
        assert_eq!(parts().len(), 51);
        assert_eq!(parts()[48].0, "hour_48");
        assert_eq!(parts()[49].0, "today");
        // At 10:59:59 the hours move on before the next point.
        let late = parse_rfc3339("2026-11-07T11:59:59Z").unwrap();
        assert_eq!(
            next_change(&f, late),
            parse_rfc3339("2026-11-07T12:00:00Z").unwrap()
        );
        let after = parse_rfc3339("2026-11-07T12:10:00Z").unwrap();
        assert_eq!(
            next_change(&f, after),
            parse_rfc3339("2026-11-07T13:00:00Z").unwrap()
        );
        // At night nothing is expected, and all of today is to come.
        let night = parse_rfc3339("2026-11-07T05:00:00Z").unwrap();
        let v = values(&f, night);
        assert_eq!(get(&v, "now", "power"), Some(&Data::Number(0.0)));
        assert_eq!(get(&v, "today", "energy_remaining"), Some(&Data::Number(4801.0)));
        // The next day, before a new estimate: today is the old tomorrow.
        let next = parse_rfc3339("2026-11-08T13:00:00Z").unwrap();
        let v = values(&f, next);
        assert_eq!(get(&v, "today", "energy"), Some(&Data::Number(9269.0)));
        assert_eq!(get(&v, "tomorrow", "energy"), None);
        assert!(covers(&f, next));
        assert!(!covers(&f, parse_rfc3339("2026-11-10T13:00:00Z").unwrap()));
    }

    #[test]
    fn addresses_and_errors() {
        assert_eq!(
            path(51.5169, -0.1342, 35, 180, 5.0),
            "/estimate/51.517/-0.134/35/0/5?time=utc"
        );
        assert_eq!(
            path(46.0, -1.0, 20, 90, 3.25),
            "/estimate/46.000/-1.000/20/-90/3.25?time=utc"
        );
        let limit = r#"{"result":null,"message":{"code":429,"type":"error","text":"Rate limit for API calls reached.","info":{}}}"#;
        assert_eq!(
            message(limit.as_bytes()).as_deref(),
            Some("Rate limit for API calls reached.")
        );
        assert!(parse(limit.as_bytes()).is_err());
    }
}
