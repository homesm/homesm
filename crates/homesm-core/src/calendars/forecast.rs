//! The weather at an event's place and time (api.md, "The weather at an
//! event"): `GET /calendar/forecast`. The one level function comes first:
//! an event whose place the asker does not see (below `titles`: a private
//! event of someone else, a calendar seen at `busy`, one hidden) answers as
//! one that does not exist, and no module is asked. Then the point (the
//! event's own, else its zone's centre, else the home's place), rounded to
//! two decimals, about a kilometre: a module that offers `forecast` is
//! asked for the next ten days there, and its answer is kept in memory
//! for 30 minutes, for at most [`MAX_POINTS`] points. Nothing of it goes
//! on disk, and nothing of the event leaves the core but that point.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_protocol::{self as proto, WeatherForecast, WeatherForecastParams, method};
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, Auth};
use crate::calendar::{self as cal, Detail, Item, Surface};
use crate::core::{Core, lock};
use crate::model::Right;

type R = Result<Response, ApiError>;

/// How long a module's answer for a point is used.
pub const KEEP_FOR: i64 = 30 * MINUTE;
/// Points whose answers are kept, at most.
pub const MAX_POINTS: usize = 64;
/// The longest stretch of an event summed up.
pub const MAX_STRETCH: i64 = 3 * DAY;
/// Where an event is looked for: from a day before now (one just ended)
/// to as far as a module is asked.
const BEFORE: i64 = DAY;
const AHEAD: i64 = WeatherForecastParams::MAX_SPAN_MS;
/// The occurrences of one calendar looked through, at most.
const MAX_LOOKED: usize = 2_000;

/// The catalogue's weather conditions, from the mildest to the worst: an
/// event's weather is the worst of its steps (thunder, snow, sleet, rain,
/// fog, cloudy, partly cloudy, clear).
const CONDITIONS: [&str; 13] = [
    "clear",
    "mostly_clear",
    "partly_cloudy",
    "cloudy",
    "fog",
    "light_rain",
    "rain",
    "heavy_rain",
    "sleet",
    "light_snow",
    "snow",
    "heavy_snow",
    "thunderstorm",
];

/// A point rounded to two decimals, in hundredths of a degree.
type Key = (i32, i32);

fn key_of(latitude: f64, longitude: f64) -> Key {
    let h = |x: f64| {
        (WeatherForecastParams::round(x) * 100.0)
            .round()
            .clamp(-18_000.0, 18_000.0) as i32
    };
    (h(latitude), h(longitude))
}

/// One step of a module's answer, kept small: its start, its length in
/// seconds, its weather's place in [`CONDITIONS`], and its temperature,
/// precipitation and wind in tenths (`None` where the module gave none).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Step {
    starts: i64,
    secs: u32,
    cond: u8,
    temp: Option<i16>,
    mm: Option<u16>,
    wind: Option<u16>,
}

impl Step {
    fn ends(&self) -> i64 {
        self.starts + i64::from(self.secs) * 1000
    }
}

/// A module's answer for a point, when it was had, and its steps.
#[derive(Debug, Clone)]
struct Kept {
    at: i64,
    until: i64,
    steps: Arc<[Step]>,
}

/// The answers kept, by point: in memory only.
#[derive(Debug, Default)]
pub struct Cache {
    points: HashMap<Key, Kept>,
}

impl Cache {
    fn get(&self, key: Key, now: i64) -> Option<Kept> {
        self.points.get(&key).filter(|k| now - k.at < KEEP_FOR).cloned()
    }

    /// Keeps an answer; with [`MAX_POINTS`] kept, those too old go, else
    /// the oldest.
    fn put(&mut self, key: Key, kept: Kept, now: i64) {
        if !self.points.contains_key(&key) && self.points.len() >= MAX_POINTS {
            self.points.retain(|_, k| now - k.at < KEEP_FOR);
            if self.points.len() >= MAX_POINTS
                && let Some(oldest) = self.points.iter().min_by_key(|(_, k)| k.at).map(|(k, _)| *k)
            {
                self.points.remove(&oldest);
            }
        }
        self.points.insert(key, kept);
    }
}

fn tenths(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite()).map(|x| (x * 10.0).round())
}

/// A module's answer, read into steps: those it cannot be read of are left
/// out.
fn read(f: &WeatherForecast) -> Option<(i64, Vec<Step>)> {
    let until = parse_rfc3339(&f.until)?;
    let mut steps: Vec<Step> = f
        .points
        .iter()
        .take(WeatherForecast::MAX_POINTS)
        .filter_map(|p| {
            let starts = parse_rfc3339(&p.starts)?;
            let ends = parse_rfc3339(&p.ends)?;
            let secs = u32::try_from((ends - starts) / 1000).ok().filter(|s| *s > 0)?;
            Some(Step {
                starts,
                secs,
                cond: u8::try_from(CONDITIONS.iter().position(|c| *c == p.condition)?).ok()?,
                temp: tenths(p.temperature).map(|x| x.clamp(-900.0, 700.0) as i16),
                mm: tenths(p.precipitation).map(|x| x.clamp(0.0, 10_000.0) as u16),
                wind: tenths(p.wind_speed).map(|x| x.clamp(0.0, 1_500.0) as u16),
            })
        })
        .collect();
    steps.sort_by_key(|s| s.starts);
    Some((until, steps))
}

/// What the answer says of a stretch.
#[derive(Debug, Clone, PartialEq)]
struct Summary {
    starts: i64,
    ends: i64,
    cond: u8,
    min: Option<i16>,
    max: Option<i16>,
    mm: Option<u32>,
    wind: Option<u16>,
}

/// The steps that overlap `from` to `to`, summed up: the worst weather,
/// the lowest and highest temperature, all the precipitation, the
/// strongest wind; the stretch they cover.
fn summary(steps: &[Step], from: i64, to: i64) -> Option<Summary> {
    let over: Vec<&Step> = steps
        .iter()
        .filter(|s| s.ends() > from && s.starts < to)
        .collect();
    let first = over.first()?;
    let last = over.last()?;
    Some(Summary {
        starts: first.starts,
        ends: last.ends(),
        cond: over.iter().map(|s| s.cond).max().unwrap_or(0),
        min: over.iter().filter_map(|s| s.temp).min(),
        max: over.iter().filter_map(|s| s.temp).max(),
        mm: over
            .iter()
            .filter_map(|s| s.mm)
            .map(u32::from)
            .reduce(|a, b| a.saturating_add(b)),
        wind: over.iter().filter_map(|s| s.wind).max(),
    })
}

/// The stretch of an event the weather is told for: its own span, the
/// hour that holds its start when it is timed and shorter than an hour;
/// then from no earlier than this hour, within the forecast, at most
/// [`MAX_STRETCH`]. None when nothing of it is left within the forecast.
fn stretch(i: &Item, now: i64, until: i64) -> Option<(i64, i64)> {
    let (s, e) = if !i.all_day && i.ends - i.starts < HOUR {
        let h = i.starts.div_euclid(HOUR) * HOUR;
        (h, h + HOUR)
    } else {
        (i.starts, i.ends)
    };
    let s = s.max(now.div_euclid(HOUR) * HOUR);
    let e = e.min(until).min(s + MAX_STRETCH);
    (e > s && i.ends > now).then_some((s, e))
}

#[derive(Deserialize)]
pub(crate) struct ForecastQuery {
    calendar: String,
    event: String,
    occurrence: Option<String>,
}

fn no_forecast(msg: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "no_forecast", msg)
}

fn unavailable(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "forecast_unavailable", msg)
}

/// Where the weather is asked for: the event's point, its zone's centre,
/// or the home's place (also for a place in the home's own circle); and
/// which of them.
fn point_of(core: &Core, home: &str, i: &Item) -> Option<((f64, f64), &'static str)> {
    let m = lock(&core.model);
    let zone = i.place_zone.as_deref();
    // A place in the home's own circle is the home.
    if zone == Some(home) {
        return m.location_of(home).map(|at| (at, "home"));
    }
    if let Some(p) = i.place_point {
        return Some(((p.latitude(), p.longitude()), "event"));
    }
    if let Some(z) = m
        .whereabouts
        .homes
        .get(home)
        .and_then(|s| s.zones.iter().find(|x| Some(x.id.as_str()) == zone))
    {
        return Some(((z.latitude, z.longitude), "zone"));
    }
    m.location_of(home).map(|at| (at, "home"))
}

/// The occurrence asked for, whole, from a day before now to ten days
/// ahead: the one named, else the event's first that has not ended.
async fn find(core: &Arc<Core>, calendar: &str, q: &ForecastQuery, now: i64) -> Option<Item> {
    let ids = [calendar.to_owned()];
    let (list, _) = super::api::occurrences(core, &ids, now - BEFORE, now + AHEAD, MAX_LOOKED).await;
    let x = lock(&core.calendars).cals.get(calendar).cloned()?;
    let mut mine: Vec<Item> = list
        .into_iter()
        .filter(|o| o.occurrence.event == q.event)
        .map(|o| cal::item_from(o, &x.sharing, x.colour.as_deref(), !x.kept()))
        .filter(|i| q.occurrence.as_ref().is_none_or(|o| *o == i.occurrence))
        .collect();
    mine.sort_by_key(|i| i.starts);
    let pick = mine.iter().position(|i| i.ends > now).unwrap_or(0);
    (pick < mine.len()).then(|| mine.swap_remove(pick))
}

/// The answer of a module that offers `forecast` for a point, kept or
/// asked for now.
async fn forecast_at(core: &Arc<Core>, key: Key, now: i64) -> Result<Kept, ApiError> {
    if let Some(k) = lock(&core.calendars).forecasts.get(key, now) {
        return Ok(k);
    }
    let modules: Vec<String> = lock(&core.host.mods).keys().cloned().collect();
    let modules: Vec<String> = modules
        .into_iter()
        .filter(|m| core.host.offers(m, proto::offer::FORECAST) && core.host.is_running(m))
        .collect();
    if modules.is_empty() {
        return Err(unavailable("no module gives the weather at a place"));
    }
    let from = now.div_euclid(HOUR) * HOUR;
    let params = WeatherForecastParams::new(
        f64::from(key.0) / 100.0,
        f64::from(key.1) / 100.0,
        from,
        from + AHEAD,
    );
    let params = serde_json::to_value(&params).map_err(|e| ApiError::internal(e.to_string()))?;
    let mut last = String::from("no module gives the weather at a place now");
    for m in modules {
        match core
            .host
            .call(
                &m,
                method::WEATHER_FORECAST,
                params.clone(),
                proto::REQUEST_TIMEOUT_MS,
            )
            .await
        {
            Ok(v) => {
                let f: WeatherForecast = serde_json::from_value(v)
                    .map_err(|e| unavailable(format!("the module's forecast cannot be read: {e}")))?;
                let (until, steps) =
                    read(&f).ok_or_else(|| unavailable("the module's forecast cannot be read"))?;
                let kept = Kept {
                    at: now,
                    until,
                    steps: steps.into(),
                };
                lock(&core.calendars).forecasts.put(key, kept.clone(), now);
                return Ok(kept);
            }
            // A module that cannot give it now (the online module without a
            // forecast from MET Norway): the next is asked.
            Err(e) if e.code == proto::code::METHOD_NOT_FOUND => last = e.message,
            Err(e) => return Err(unavailable(e.message)),
        }
    }
    Err(unavailable(last))
}

/// `GET /calendar/forecast`: the weather at an event's place over its
/// time, summed up (`EventForecast`).
pub(crate) async fn forecast_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Query(q): Query<ForecastQuery>,
) -> R {
    let a = super::api::may(&core, &p, &q.calendar, Right::See)?;
    let now = now_ms();
    let item = find(&core, &q.calendar, &q, now)
        .await
        .ok_or_else(|| no_forecast("no forecast for this event: it has ended or lies beyond the forecast"))?;
    // The gate: the weather tells where an event is, so only those who see
    // its place (`titles` and above) are told; no module is asked for
    // anyone else.
    let seen = cal::seen(&a.viewer, Surface::App, &item)
        .filter(|i| i.detail >= Detail::Titles)
        .ok_or_else(|| ApiError::not_found("event"))?;
    if seen.ends <= now {
        return Err(no_forecast("the event has ended"));
    }
    let home = a.cal.home.clone();
    let ((lat, lon), place) = point_of(&core, &home, &seen)
        .ok_or_else(|| no_forecast("neither the event nor the home has a place"))?;
    // An event that starts beyond the forecast asks for nothing.
    if seen.starts >= now + AHEAD {
        return Err(no_forecast("the event lies beyond the forecast"));
    }
    let kept = forecast_at(&core, key_of(lat, lon), now).await?;
    let (from, to) =
        stretch(&seen, now, kept.until).ok_or_else(|| no_forecast("the event lies beyond the forecast"))?;
    let s = summary(&kept.steps, from, to)
        .ok_or_else(|| no_forecast("the forecast has nothing for this event"))?;
    let tenth = |x: i64| x as f64 / 10.0;
    let mut v = json!({
        "place": place,
        "starts": format_rfc3339(s.starts),
        "ends": format_rfc3339(s.ends),
        "condition": CONDITIONS.get(usize::from(s.cond)).copied().unwrap_or("cloudy"),
        "daylight": daylight(from, to, lat, lon),
    });
    if let Some(x) = s.min {
        v["temperature_min"] = json!(tenth(i64::from(x)));
    }
    if let Some(x) = s.max {
        v["temperature_max"] = json!(tenth(i64::from(x)));
    }
    if let Some(x) = s.mm {
        v["precipitation"] = json!(tenth(i64::from(x)));
    }
    if let Some(x) = s.wind {
        v["wind_speed_max"] = json!(tenth(i64::from(x)));
    }
    Ok((StatusCode::OK, axum::Json(v)).into_response())
}

/// Whether the sun is up at some time from `from` to `to`, looked at every
/// hour and at the end: an evening's clear sky is shown with a moon.
fn daylight(from: i64, to: i64, latitude: f64, longitude: f64) -> bool {
    let up = |t: i64| homesm_base::sun::elevation(t, latitude, longitude) > -0.833;
    up(to) || (0..).map(|i| from + i * HOUR).take_while(|t| *t < to).any(up)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_protocol::ForecastPoint;

    const T0: i64 = 1_795_003_200_000; // a full hour

    fn answer() -> WeatherForecast {
        let mut points = Vec::new();
        for h in 0..6 {
            let cond = if h == 2 { "rain" } else { "partly_cloudy" };
            points.push(
                ForecastPoint::new(T0 + h * HOUR, T0 + (h + 1) * HOUR, cond)
                    .temperature(Some(9.0 + h as f64))
                    .precipitation(Some(if h == 2 { 2.5 } else { 0.0 }))
                    .wind_speed(Some(3.0 + h as f64 / 10.0)),
            );
        }
        points
            .push(ForecastPoint::new(T0 + 6 * HOUR, T0 + 12 * HOUR, "thunderstorm").temperature(Some(15.0)));
        points.push(ForecastPoint::new(T0 + 12 * HOUR, T0 + 18 * HOUR, "made_up"));
        WeatherForecast::new(points, T0 + 12 * HOUR)
    }

    #[test]
    fn the_worst_weather_and_the_sums_of_a_stretch() {
        let (until, steps) = read(&answer()).unwrap();
        assert_eq!(until, T0 + 12 * HOUR);
        assert_eq!(steps.len(), 7, "a condition not known is left out");
        let s = summary(&steps, T0 + HOUR + 30 * MINUTE, T0 + 4 * HOUR).unwrap();
        assert_eq!((s.starts, s.ends), (T0 + HOUR, T0 + 4 * HOUR));
        assert_eq!(CONDITIONS[usize::from(s.cond)], "rain");
        assert_eq!(
            (s.min, s.max, s.mm, s.wind),
            (Some(100), Some(120), Some(25), Some(33))
        );
        let s = summary(&steps, T0 + 5 * HOUR, T0 + 7 * HOUR).unwrap();
        assert_eq!(CONDITIONS[usize::from(s.cond)], "thunderstorm");
        assert!(summary(&steps, T0 + 20 * HOUR, T0 + 21 * HOUR).is_none());
        // Thunder, snow, sleet, rain, fog, cloudy, partly cloudy, clear.
        let rank = |c: &str| CONDITIONS.iter().position(|x| *x == c).unwrap();
        for w in [
            "thunderstorm",
            "snow",
            "sleet",
            "rain",
            "fog",
            "cloudy",
            "partly_cloudy",
            "clear",
        ]
        .windows(2)
        {
            assert!(rank(w[0]) > rank(w[1]), "{w:?}");
        }
    }

    #[test]
    fn an_evening_in_winter_is_dark_and_a_whole_day_is_not() {
        let at = |s: &str| parse_rfc3339(s).unwrap();
        let london = |from: &str, to: &str| daylight(at(from), at(to), 51.5, -0.13);
        assert!(!london("2026-12-30T20:45:00Z", "2026-12-30T21:15:00Z"));
        assert!(london("2026-12-30T15:00:00Z", "2026-12-30T18:00:00Z"));
        assert!(london("2026-12-30T07:00:00Z", "2026-12-30T08:30:00Z"));
        assert!(london("2026-06-21T19:30:00Z", "2026-06-21T21:00:00Z"));
        // Whole days, from midnight to midnight.
        assert!(london("2026-12-30T00:00:00Z", "2026-12-31T00:00:00Z"));
        assert!(london("2026-12-30T00:00:00Z", "2027-01-01T00:00:00Z"));
    }

    #[test]
    fn a_point_is_rounded_to_about_a_kilometre() {
        assert_eq!(key_of(51.514311234, -0.174459), (5151, -17));
        assert_eq!(key_of(-33.86785, 151.20732), (-3387, 15121));
    }

    #[test]
    fn the_cache_keeps_64_points_for_30_minutes() {
        let mut c = Cache::default();
        let k = |i: i32| (i, 0);
        let kept = |at: i64| Kept {
            at,
            until: at,
            steps: Arc::from(Vec::new()),
        };
        for i in 0..MAX_POINTS as i32 {
            c.put(k(i), kept(T0 + i64::from(i)), T0 + 100);
        }
        c.put(k(1000), kept(T0 + 100), T0 + 100);
        assert_eq!(c.points.len(), MAX_POINTS);
        assert!(c.get(k(0), T0 + 100).is_none(), "the oldest went");
        assert!(c.get(k(1), T0 + 100).is_some());
        assert!(c.get(k(1), T0 + 1 + KEEP_FOR).is_none(), "too old");
    }
}
