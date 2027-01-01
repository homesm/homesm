//! MET Norway's Locationforecast 2.0, `compact`: the answer read into a
//! short series of points, and the values of each part of a weather device
//! (now, the next hours, the days) worked out from it at a given moment.

use homesm_base::Data;
use homesm_base::time::{HOUR, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// The largest answer taken, unpacked (a compact forecast is about 40 KiB).
pub const BODY_LIMIT: usize = 512 * 1024;
/// Points kept from one forecast, at most (MET sends about 90).
pub const MAX_POINTS: usize = 240;
/// Hours and days ahead, each a part.
pub const HOURS: u32 = 12;
pub const DAYS: u32 = 7;
/// The sun's centre this far below the horizon is sunrise and sunset.
const HORIZON: f64 = -0.833;

pub const CAPABILITY: &str = "weather";
pub const NOW_VALUES: &[&str] = &[
    "condition",
    "temperature",
    "humidity",
    "wind_speed",
    "wind_direction",
    "pressure",
    "precipitation",
    "cloud_cover",
    "daylight",
];
pub const HOUR_VALUES: &[&str] = &[
    "starts",
    "condition",
    "temperature",
    "precipitation",
    "wind_speed",
    "daylight",
];
pub const DAY_VALUES: &[&str] = &[
    "starts",
    "condition",
    "temperature_max",
    "temperature_min",
    "precipitation",
    "wind_speed",
];

/// The catalogue's weather conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cond {
    Clear,
    MostlyClear,
    PartlyCloudy,
    Cloudy,
    Fog,
    LightRain,
    Rain,
    HeavyRain,
    Sleet,
    LightSnow,
    Snow,
    HeavySnow,
    Thunderstorm,
}

impl Cond {
    /// MET's symbol code (`lightrainshowers_day`), without its time of day.
    pub fn from_symbol(code: &str) -> Option<Cond> {
        let base = code.split('_').next()?;
        if base.contains("thunder") {
            return Some(Cond::Thunderstorm);
        }
        if base.contains("sleet") {
            return Some(Cond::Sleet);
        }
        Some(match base {
            "clearsky" => Cond::Clear,
            "fair" => Cond::MostlyClear,
            "partlycloudy" => Cond::PartlyCloudy,
            "cloudy" => Cond::Cloudy,
            "fog" => Cond::Fog,
            "lightrain" | "lightrainshowers" => Cond::LightRain,
            "rain" | "rainshowers" => Cond::Rain,
            "heavyrain" | "heavyrainshowers" => Cond::HeavyRain,
            "lightsnow" | "lightsnowshowers" => Cond::LightSnow,
            "snow" | "snowshowers" => Cond::Snow,
            "heavysnow" | "heavysnowshowers" => Cond::HeavySnow,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Cond::Clear => "clear",
            Cond::MostlyClear => "mostly_clear",
            Cond::PartlyCloudy => "partly_cloudy",
            Cond::Cloudy => "cloudy",
            Cond::Fog => "fog",
            Cond::LightRain => "light_rain",
            Cond::Rain => "rain",
            Cond::HeavyRain => "heavy_rain",
            Cond::Sleet => "sleet",
            Cond::LightSnow => "light_snow",
            Cond::Snow => "snow",
            Cond::HeavySnow => "heavy_snow",
            Cond::Thunderstorm => "thunderstorm",
        }
    }

    /// How much a condition weighs when parts of a day are summed up: a
    /// storm outweighs rain, rain a clear sky.
    fn weight(self) -> u8 {
        match self {
            Cond::Clear => 0,
            Cond::MostlyClear => 1,
            Cond::PartlyCloudy => 2,
            Cond::Cloudy => 3,
            Cond::Fog => 4,
            Cond::LightRain => 5,
            Cond::LightSnow => 6,
            Cond::Rain => 7,
            Cond::Sleet => 8,
            Cond::Snow => 9,
            Cond::HeavyRain => 10,
            Cond::HeavySnow => 11,
            Cond::Thunderstorm => 12,
        }
    }
}

/// What a period after a point brings: its weather and its precipitation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Period {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<Cond>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mm: Option<f32>,
}

/// One point of the forecast: the conditions at a full hour, and what the
/// hour, the six hours and the twelve hours after it bring.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Milliseconds since 1970, UTC.
    pub t: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hum: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wind: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pres: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p1: Option<Period>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p6: Option<Period>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c12: Option<Cond>,
}

// What is read of MET's answer; everything else in it is skipped.
#[derive(Deserialize)]
struct Doc {
    properties: Props,
}
#[derive(Deserialize)]
struct Props {
    timeseries: Vec<Step>,
}
#[derive(Deserialize)]
struct Step {
    time: String,
    data: StepData,
}
#[derive(Deserialize)]
struct StepData {
    instant: Option<Inst>,
    next_1_hours: Option<Next>,
    next_6_hours: Option<Next>,
    next_12_hours: Option<Next>,
}
#[derive(Deserialize)]
struct Inst {
    details: Option<Details>,
}
#[derive(Deserialize, Default)]
struct Details {
    air_temperature: Option<f64>,
    relative_humidity: Option<f64>,
    wind_speed: Option<f64>,
    wind_from_direction: Option<f64>,
    air_pressure_at_sea_level: Option<f64>,
    cloud_area_fraction: Option<f64>,
    precipitation_amount: Option<f64>,
}
#[derive(Deserialize)]
struct Next {
    summary: Option<Summary>,
    details: Option<Details>,
}
#[derive(Deserialize)]
struct Summary {
    symbol_code: String,
}

fn finite(v: Option<f64>) -> Option<f32> {
    v.filter(|x| x.is_finite()).map(|x| x as f32)
}

fn period(n: &Option<Next>) -> Option<Period> {
    let n = n.as_ref()?;
    let p = Period {
        cond: n.summary.as_ref().and_then(|s| Cond::from_symbol(&s.symbol_code)),
        mm: finite(n.details.as_ref().and_then(|d| d.precipitation_amount)).map(|x| x.max(0.0)),
    };
    (p.cond.is_some() || p.mm.is_some()).then_some(p)
}

/// Reads a forecast: its points in time order, at most [`MAX_POINTS`].
pub fn parse(body: &[u8]) -> Result<Vec<Point>, String> {
    let doc: Doc = serde_json::from_slice(body).map_err(|e| format!("the forecast cannot be read: {e}"))?;
    let mut out: Vec<Point> = Vec::new();
    for s in doc.properties.timeseries {
        let Some(t) = parse_rfc3339(&s.time) else { continue };
        let d = s.data.instant.and_then(|i| i.details).unwrap_or_default();
        out.push(Point {
            t,
            temp: finite(d.air_temperature),
            hum: finite(d.relative_humidity).map(|x| x.clamp(0.0, 100.0)),
            wind: finite(d.wind_speed).map(|x| x.max(0.0)),
            dir: finite(d.wind_from_direction).map(|x| x.rem_euclid(360.0)),
            pres: finite(d.air_pressure_at_sea_level),
            cloud: finite(d.cloud_area_fraction).map(|x| x.clamp(0.0, 100.0)),
            p1: period(&s.data.next_1_hours),
            p6: period(&s.data.next_6_hours),
            c12: s
                .data
                .next_12_hours
                .as_ref()
                .and_then(|n| n.summary.as_ref())
                .and_then(|s| Cond::from_symbol(&s.symbol_code)),
        });
    }
    out.sort_by_key(|p| p.t);
    out.dedup_by_key(|p| p.t);
    out.truncate(MAX_POINTS);
    if out.is_empty() {
        return Err("the forecast has no points".into());
    }
    Ok(out)
}

/// A new forecast, with the points of the old one from `keep_from` (the
/// start of today) that it no longer has: the hours of today that have
/// passed, as they were last forecast, so that today keeps its highest
/// temperature and its precipitation.
pub fn merge(old: &[Point], new: Vec<Point>, keep_from: i64) -> Vec<Point> {
    let first = new.first().map_or(i64::MAX, |p| p.t);
    let mut out: Vec<Point> = old
        .iter()
        .filter(|p| p.t >= keep_from && p.t < first)
        .cloned()
        .collect();
    out.extend(new);
    out.truncate(MAX_POINTS);
    out
}

/// The parts of a weather device, in order, with their labels.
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
    for d in 0..DAYS {
        out.push((day_part(d), day_label(d), DAY_VALUES));
    }
    out
}

fn day_part(d: u32) -> String {
    match d {
        0 => "today".into(),
        1 => "tomorrow".into(),
        _ => format!("day_{d}"),
    }
}

fn day_label(d: u32) -> String {
    match d {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        _ => format!("In {d} days"),
    }
}

/// Where and when the values are worked out.
pub struct At<'a> {
    pub now: i64,
    pub tz: &'a TimeZone,
    pub latitude: f64,
    pub longitude: f64,
}

impl At<'_> {
    fn daylight(&self, t: i64) -> bool {
        homesm_base::sun::elevation(t, self.latitude, self.longitude) > HORIZON
    }
}

/// One value of one part; `None` when the forecast does not have it.
pub type Value = (String, &'static str, Option<Data>);

fn num(v: Option<f32>) -> Option<Data> {
    v.map(|x| Data::Number(((x as f64) * 10.0).round() / 10.0))
}

fn text(s: &str) -> Option<Data> {
    Some(Data::Text(s.to_owned()))
}

/// Every value of every part at `at.now`.
pub fn values(points: &[Point], at: &At) -> Vec<Value> {
    let mut out = Vec::new();
    let t0 = at.now.div_euclid(HOUR) * HOUR;
    let hourly = |t: i64| points.iter().find(|p| p.t == t && p.p1.is_some());
    let now = hourly(t0);
    for v in NOW_VALUES {
        let d = now.and_then(|p| match *v {
            "condition" => p.p1.and_then(|x| x.cond).map(|c| Data::Text(c.as_str().into())),
            "temperature" => num(p.temp),
            "humidity" => num(p.hum),
            "wind_speed" => num(p.wind),
            "wind_direction" => num(p.dir),
            "pressure" => num(p.pres),
            "precipitation" => num(p.p1.and_then(|x| x.mm)),
            "cloud_cover" => num(p.cloud),
            "daylight" => Some(Data::Bool(at.daylight(at.now))),
            _ => None,
        });
        out.push(("now".to_owned(), *v, d));
    }
    for k in 1..=HOURS {
        let t = t0 + k as i64 * HOUR;
        let p = hourly(t);
        for v in HOUR_VALUES {
            let d = p.and_then(|p| match *v {
                "starts" => text(&format_rfc3339(p.t)),
                "condition" => p.p1.and_then(|x| x.cond).map(|c| Data::Text(c.as_str().into())),
                "temperature" => num(p.temp),
                "precipitation" => num(p.p1.and_then(|x| x.mm)),
                "wind_speed" => num(p.wind),
                "daylight" => Some(Data::Bool(at.daylight(p.t + HOUR / 2))),
                _ => None,
            });
            out.push((format!("hour_{k}"), *v, d));
        }
    }
    let today = at.tz.local_day(at.now);
    for d in 0..DAYS {
        let start = at.tz.at_day_time(today + d as i64, 0);
        let end = at.tz.at_day_time(today + d as i64 + 1, 0);
        let day = Day::of(points, start, end);
        for v in DAY_VALUES {
            let data = day.as_ref().and_then(|x| match *v {
                "starts" => text(&format_rfc3339(start)),
                "condition" => x.cond.map(|c| Data::Text(c.as_str().into())),
                "temperature_max" => num(x.max),
                "temperature_min" => num(x.min),
                "precipitation" => num(x.mm),
                "wind_speed" => num(x.wind),
                _ => None,
            });
            out.push((day_part(d), *v, data));
        }
    }
    out
}

struct Day {
    cond: Option<Cond>,
    max: Option<f32>,
    min: Option<f32>,
    mm: Option<f32>,
    wind: Option<f32>,
}

impl Day {
    fn of(points: &[Point], start: i64, end: i64) -> Option<Day> {
        let idx: Vec<usize> = (0..points.len())
            .filter(|&i| points[i].t >= start && points[i].t < end)
            .collect();
        if idx.is_empty() {
            return None;
        }
        let fold = |f: fn(&Point) -> Option<f32>, pick: fn(f32, f32) -> f32| {
            idx.iter().filter_map(|&i| f(&points[i])).reduce(pick)
        };
        // Precipitation: an hour's amount where the next point is an hour
        // on, else the six hours' (where the forecast steps by six).
        let mut mm: Option<f32> = None;
        for &i in &idx {
            let p = &points[i];
            let hourly = points.get(i + 1).is_some_and(|n| n.t == p.t + HOUR);
            let amount = match (p.p1.and_then(|x| x.mm), p.p6.and_then(|x| x.mm)) {
                (Some(a), _) if hourly => Some(a),
                (_, Some(b)) => Some(b),
                (a, None) => a,
            };
            if let Some(a) = amount {
                mm = Some(mm.unwrap_or(0.0) + a);
            }
        }
        Some(Day {
            cond: day_condition(points, &idx, start),
            max: fold(|p| p.temp, f32::max),
            min: fold(|p| p.temp, f32::min),
            mm,
            wind: fold(|p| p.wind, f32::max),
        })
    }
}

/// A day's weather: MET's own summary of the twelve hours from about six
/// in the morning; where the forecast has none, the weightiest of its
/// six-hour or hourly periods by day.
fn day_condition(points: &[Point], idx: &[usize], start: i64) -> Option<Cond> {
    let six = start + 6 * HOUR;
    let morning = idx
        .iter()
        .map(|&i| &points[i])
        .filter(|p| p.t >= start + 5 * HOUR && p.t < start + 8 * HOUR && p.c12.is_some())
        .min_by_key(|p| (p.t - six).abs());
    if let Some(c) = morning.and_then(|p| p.c12) {
        return Some(c);
    }
    let pts: Vec<&Point> = idx.iter().map(|&i| &points[i]).collect();
    let daytime = |p: &Point| p.t >= six && p.t < start + 18 * HOUR;
    let heaviest = |conds: Vec<Cond>| conds.into_iter().max_by_key(|c| c.weight());
    heaviest(
        pts.iter()
            .filter(|p| daytime(p))
            .filter_map(|p| p.p6.and_then(|x| x.cond))
            .collect(),
    )
    .or_else(|| {
        heaviest(
            pts.iter()
                .filter(|p| daytime(p))
                .filter_map(|p| p.p1.and_then(|x| x.cond))
                .collect(),
        )
    })
    .or_else(|| {
        heaviest(
            pts.iter()
                .filter_map(|p| p.p1.and_then(|x| x.cond).or(p.p6.and_then(|x| x.cond)))
                .collect(),
        )
    })
}

/// When the parts move on next: the next full hour, or local midnight if
/// that comes first.
pub fn next_change(now: i64, tz: &TimeZone) -> i64 {
    let hour = (now.div_euclid(HOUR) + 1) * HOUR;
    let midnight = tz.at_day_time(tz.local_day(now) + 1, 0);
    hour.min(if midnight > now { midnight } else { hour })
}

/// Whether the forecast has the current hour.
pub fn covers(points: &[Point], now: i64) -> bool {
    let t0 = now.div_euclid(HOUR) * HOUR;
    points.iter().any(|p| p.t == t0 && p.p1.is_some())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const T0: i64 = 1_794_078_000_000; // 2026-11-07T20:00:00Z

    fn sample() -> Vec<u8> {
        // In MET's shape: hourly points, then six-hourly ones.
        let mut steps = Vec::new();
        for h in 0..60 {
            let t = format_rfc3339(T0 + h * HOUR).replace(".000", "");
            let sym = if (20..24).contains(&h) {
                "rainshowers_day"
            } else {
                "partlycloudy_night"
            };
            let mm = if (20..24).contains(&h) { 1.5 } else { 0.0 };
            let mut data = serde_json::json!({
                "instant": {"details": {"air_pressure_at_sea_level": 1028.8, "air_temperature": 4.0 + (h % 24) as f64 / 2.0,
                    "cloud_area_fraction": 97.7, "relative_humidity": 91.5, "wind_from_direction": 80.9, "wind_speed": 1.6}},
                "next_1_hours": {"summary": {"symbol_code": sym}, "details": {"precipitation_amount": mm}},
            });
            if h < 54 {
                data["next_6_hours"] = serde_json::json!({"summary": {"symbol_code": "cloudy"}, "details": {"precipitation_amount": 0.0}});
                data["next_12_hours"] =
                    serde_json::json!({"summary": {"symbol_code": "cloudy"}, "details": {}});
            }
            steps.push(serde_json::json!({"time": t, "data": data}));
        }
        for k in 0..30 {
            let t = format_rfc3339(T0 + 65 * HOUR + k * 6 * HOUR).replace(".000", "");
            steps.push(serde_json::json!({"time": t, "data": {
                "instant": {"details": {"air_temperature": 10.0, "wind_speed": 3.0}},
                "next_6_hours": {"summary": {"symbol_code": "heavysnowshowersandthunder_day"}, "details": {"precipitation_amount": 6.0}},
                "next_12_hours": {"summary": {"symbol_code": "snow"}, "details": {}}}}));
        }
        serde_json::to_vec(&serde_json::json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [-0.14, 51.51, 298]},
            "properties": {"meta": {"updated_at": "2026-11-07T20:17:42Z", "units": {}}, "timeseries": steps}}))
        .unwrap()
    }

    fn find<'a>(vals: &'a [Value], part: &str, value: &str) -> Option<&'a Data> {
        vals.iter()
            .find(|(p, v, _)| p == part && *v == value)
            .and_then(|(_, _, d)| d.as_ref())
    }

    #[test]
    fn symbols() {
        assert_eq!(Cond::from_symbol("clearsky_night"), Some(Cond::Clear));
        assert_eq!(Cond::from_symbol("fair_polartwilight"), Some(Cond::MostlyClear));
        assert_eq!(Cond::from_symbol("lightrainshowers_day"), Some(Cond::LightRain));
        assert_eq!(Cond::from_symbol("heavysleetshowers_day"), Some(Cond::Sleet));
        assert_eq!(Cond::from_symbol("rainandthunder"), Some(Cond::Thunderstorm));
        assert_eq!(Cond::from_symbol("heavysnow"), Some(Cond::HeavySnow));
        assert_eq!(Cond::from_symbol("fog"), Some(Cond::Fog));
        assert_eq!(Cond::from_symbol("something_new"), None);
    }

    #[test]
    fn a_forecast_becomes_parts() {
        let pts = parse(&sample()).unwrap();
        assert_eq!(pts.len(), 90);
        let tz = TimeZone::named("Europe/London").unwrap();
        let at = At {
            now: T0 + 20 * 60_000,
            tz: &tz,
            latitude: 51.517,
            longitude: -0.134,
        };
        let v = values(&pts, &at);
        assert_eq!(
            v.len(),
            NOW_VALUES.len() + 12 * HOUR_VALUES.len() + 7 * DAY_VALUES.len()
        );
        assert_eq!(find(&v, "now", "temperature"), Some(&Data::Number(4.0)));
        assert_eq!(
            find(&v, "now", "condition"),
            Some(&Data::Text("partly_cloudy".into()))
        );
        assert_eq!(find(&v, "now", "precipitation"), Some(&Data::Number(0.0)));
        assert_eq!(
            find(&v, "now", "daylight"),
            Some(&Data::Bool(false)),
            "19:20 in London in November"
        );
        assert_eq!(
            find(&v, "hour_1", "starts"),
            Some(&Data::Text("2026-11-07T20:00:00.000Z".into()))
        );
        assert_eq!(find(&v, "hour_12", "temperature"), Some(&Data::Number(10.0)));
        // Today (local) ends at 00:00 UTC: points 19..23 UTC.
        assert_eq!(
            find(&v, "today", "starts"),
            Some(&Data::Text("2026-11-07T00:00:00.000Z".into()))
        );
        assert_eq!(find(&v, "today", "temperature_max"), Some(&Data::Number(6.0)));
        assert_eq!(find(&v, "today", "temperature_min"), Some(&Data::Number(4.0)));
        // Tomorrow: 00:00 UTC to 00:00 UTC; rain from 15:00 to 19:00 UTC.
        assert_eq!(find(&v, "tomorrow", "precipitation"), Some(&Data::Number(6.0)));
        assert_eq!(
            find(&v, "tomorrow", "condition"),
            Some(&Data::Text("cloudy".into()))
        );
        assert_eq!(find(&v, "tomorrow", "temperature_max"), Some(&Data::Number(15.5)));
        // A six-hourly day: MET's twelve-hour summary, six-hour amounts.
        assert_eq!(find(&v, "day_5", "condition"), Some(&Data::Text("snow".into())));
        assert_eq!(find(&v, "day_5", "precipitation"), Some(&Data::Number(24.0)));
        assert_eq!(find(&v, "day_5", "wind_speed"), Some(&Data::Number(3.0)));
        assert!(covers(&pts, at.now));
        // Beyond the forecast nothing is claimed.
        let late = At {
            now: T0 + 400 * HOUR,
            ..at
        };
        let v = values(&pts, &late);
        assert_eq!(find(&v, "now", "temperature"), None);
        assert!(!covers(&pts, late.now));
    }

    #[test]
    fn passed_hours_of_today_are_kept() {
        let pts = parse(&sample()).unwrap();
        let tz = TimeZone::named("Europe/London").unwrap();
        let later: Vec<Point> = pts.iter().filter(|p| p.t >= T0 + 2 * HOUR).cloned().collect();
        let today = tz.at_day_time(tz.local_day(T0), 0);
        let merged = merge(&pts, later.clone(), today);
        assert_eq!(merged.len(), pts.len());
        assert_eq!(merged[0].t, T0);
        // A new day drops yesterday's.
        let tomorrow = tz.at_day_time(tz.local_day(T0) + 1, 0);
        let merged = merge(&pts, later, tomorrow);
        assert_eq!(merged[0].t, T0 + 2 * HOUR);
    }

    #[test]
    fn parts_move_on_at_the_hour_and_at_midnight() {
        let tz = TimeZone::named("Asia/Kolkata").unwrap(); // UTC+5:30
        let now = T0 + 20 * 60_000;
        assert_eq!(next_change(now, &tz), T0 + HOUR);
        // 18:15 UTC is 23:45 in Kolkata: midnight comes first, at 18:30 UTC.
        let late = T0 - 45 * 60_000;
        assert_eq!(next_change(late, &tz), T0 - 30 * 60_000);
        let names: Vec<String> = parts().into_iter().map(|p| p.0).collect();
        assert_eq!(names.len(), 20);
        assert_eq!(names[1], "hour_1");
        assert_eq!(names[13], "today");
        assert_eq!(names[19], "day_6");
    }

    #[test]
    fn broken_answers_are_refused() {
        assert!(parse(b"{}").is_err());
        assert!(parse(br#"{"properties": {"timeseries": []}}"#).is_err());
        assert!(parse(b"<html>").is_err());
    }
}
