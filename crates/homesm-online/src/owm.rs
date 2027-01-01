//! The weather from OpenWeatherMap, with the person's own key: One Call API
//! 3.0 (`/data/3.0/onecall`: 48 hours hour by hour, then 8 days), which
//! OpenWeather's subscription "One Call by Call" opens, or the free 5-day
//! forecast (`/data/2.5/forecast`: every three hours). Its answer is read
//! into the same points as MET Norway's (`met::Point`), so the weather's
//! parts and values are worked out alike whichever service gave them.
//!
//! - **One Call:** each hour a point; beyond the hours, each day two points,
//!   at 06:00 with its lowest temperature and its weather for the day, and
//!   at 15:00 with its highest, each with half of its precipitation over
//!   six hours.
//! - **The free forecast:** each three-hour step becomes the three hours up
//!   to its time (its precipitation is that of the three hours before it),
//!   the temperature drawn from the step before to this one, a third of its
//!   precipitation in each hour. The first step is the next one ahead, so
//!   the hours from the current one up to it take its forecast.
//!
//! The key goes in the address (`appid`), as OpenWeather asks: the request
//! is private, described by its host alone.

use homesm_base::time::{HOUR, SECOND};
use homesm_base::tz::TimeZone;
use serde::Deserialize;

use crate::http;
use crate::met::{Cond, Period, Point};

/// The largest answer taken: One Call's is about 18 KiB, the forecast's 16.
pub const BODY_LIMIT: usize = 256 * 1024;
/// Read every 30 minutes: OpenWeather renews its model about every ten,
/// and One Call by Call counts every call (1,000 a day are free).
pub const EVERY: i64 = 30 * 60 * SECOND;

/// The request for a place, by the plan the key has.
pub fn request(base: &str, latitude: f64, longitude: f64, key: &str, one_call: bool) -> http::Request {
    let path = if one_call {
        format!(
            "/data/3.0/onecall?lat={latitude:.3}&lon={longitude:.3}&units=metric&exclude=minutely,alerts&appid={key}"
        )
    } else {
        format!("/data/2.5/forecast?lat={latitude:.3}&lon={longitude:.3}&units=metric&appid={key}")
    };
    http::Request::get(format!("{base}{path}"), BODY_LIMIT).private()
}

/// OpenWeather's condition codes to the catalogue's.
pub fn cond(id: u32) -> Option<Cond> {
    Some(match id {
        200..=299 => Cond::Thunderstorm,
        300..=399 | 500 | 520 => Cond::LightRain,
        501 | 521 | 531 => Cond::Rain,
        502..=504 | 522 => Cond::HeavyRain,
        511 | 611..=616 => Cond::Sleet,
        600 | 620 => Cond::LightSnow,
        601 | 621 => Cond::Snow,
        602 | 622 => Cond::HeavySnow,
        781 => Cond::Thunderstorm,
        700..=799 => Cond::Fog,
        800 => Cond::Clear,
        801 => Cond::MostlyClear,
        802 => Cond::PartlyCloudy,
        803 | 804 => Cond::Cloudy,
        _ => return None,
    })
}

#[derive(Deserialize, Default)]
struct Weather {
    id: u32,
}

#[derive(Deserialize, Default)]
struct Fall {
    #[serde(rename = "1h", default)]
    one: Option<f64>,
    #[serde(rename = "3h", default)]
    three: Option<f64>,
}

#[derive(Deserialize)]
struct Hour {
    dt: i64,
    temp: Option<f64>,
    humidity: Option<f64>,
    pressure: Option<f64>,
    clouds: Option<f64>,
    wind_speed: Option<f64>,
    wind_deg: Option<f64>,
    #[serde(default)]
    weather: Vec<Weather>,
    #[serde(default)]
    rain: Fall,
    #[serde(default)]
    snow: Fall,
}

#[derive(Deserialize)]
struct Temps {
    min: Option<f64>,
    max: Option<f64>,
}

#[derive(Deserialize)]
struct Daily {
    dt: i64,
    temp: Temps,
    humidity: Option<f64>,
    pressure: Option<f64>,
    clouds: Option<f64>,
    wind_speed: Option<f64>,
    wind_deg: Option<f64>,
    #[serde(default)]
    weather: Vec<Weather>,
    rain: Option<f64>,
    snow: Option<f64>,
}

#[derive(Deserialize)]
struct OneCall {
    #[serde(default)]
    hourly: Vec<Hour>,
    #[serde(default)]
    daily: Vec<Daily>,
}

#[derive(Deserialize)]
struct Main {
    temp: Option<f64>,
    humidity: Option<f64>,
    pressure: Option<f64>,
    sea_level: Option<f64>,
}

#[derive(Deserialize)]
struct Clouds {
    all: Option<f64>,
}

#[derive(Deserialize)]
struct Wind {
    speed: Option<f64>,
    deg: Option<f64>,
}

#[derive(Deserialize)]
struct Step {
    dt: i64,
    main: Main,
    #[serde(default)]
    weather: Vec<Weather>,
    clouds: Option<Clouds>,
    wind: Option<Wind>,
    #[serde(default)]
    rain: Fall,
    #[serde(default)]
    snow: Fall,
}

#[derive(Deserialize)]
struct Forecast {
    #[serde(default)]
    list: Vec<Step>,
}

fn f(v: Option<f64>) -> Option<f32> {
    v.filter(|x| x.is_finite()).map(|x| x as f32)
}

fn sum(a: Option<f64>, b: Option<f64>) -> Option<f32> {
    match (a, b) {
        (None, None) => None,
        (a, b) => f(Some(a.unwrap_or(0.0) + b.unwrap_or(0.0))),
    }
}

fn first_cond(w: &[Weather]) -> Option<Cond> {
    w.first().and_then(|x| cond(x.id))
}

/// The instant of a time in unix seconds; none past the year 9999.
fn at(dt: i64) -> Option<i64> {
    (0..=253_402_300_799).contains(&dt).then(|| dt * SECOND)
}

/// Reads an answer into hourly points (and two a day beyond the hours), at
/// `now`; a point without a time that can be is left out.
pub fn parse(body: &[u8], one_call: bool, tz: &TimeZone, now: i64) -> Result<Vec<Point>, String> {
    let mut out: Vec<Point> = Vec::new();
    if one_call {
        let d: OneCall =
            serde_json::from_slice(body).map_err(|e| format!("the answer cannot be read: {e}"))?;
        for h in &d.hourly {
            let Some(t) = at(h.dt) else { continue };
            out.push(Point {
                t,
                temp: f(h.temp),
                hum: f(h.humidity),
                wind: f(h.wind_speed),
                dir: f(h.wind_deg),
                pres: f(h.pressure),
                cloud: f(h.clouds),
                p1: Some(Period {
                    cond: first_cond(&h.weather),
                    mm: sum(h.rain.one, h.snow.one),
                }),
                p6: None,
                c12: None,
            });
        }
        let last = out.last().map(|p| p.t).unwrap_or(i64::MIN);
        for day in &d.daily {
            let Some(noon) = at(day.dt) else { continue };
            let local = tz.local_day(noon);
            let half = sum(day.rain, day.snow).map(|x| x / 2.0);
            let c = first_cond(&day.weather);
            for (hour, temp, c12) in [(6 * 3600, day.temp.min, c), (15 * 3600, day.temp.max, None)] {
                let t = tz.at_day_time(local, hour);
                if t <= last {
                    continue;
                }
                out.push(Point {
                    t,
                    temp: f(temp),
                    hum: f(day.humidity),
                    wind: f(day.wind_speed),
                    dir: f(day.wind_deg),
                    pres: f(day.pressure),
                    cloud: f(day.clouds),
                    p1: None,
                    p6: Some(Period { cond: c, mm: half }),
                    c12,
                });
            }
        }
    } else {
        let d: Forecast =
            serde_json::from_slice(body).map_err(|e| format!("the answer cannot be read: {e}"))?;
        let current = now.div_euclid(HOUR) * HOUR;
        for (i, s) in d.list.iter().enumerate() {
            let before = i
                .checked_sub(1)
                .and_then(|b| d.list.get(b))
                .and_then(|b| b.main.temp);
            let third = sum(s.rain.three, s.snow.three).map(|x| x / 3.0);
            let Some(at) = at(s.dt) else { continue };
            // The three hours up to the step; the first one's from the current hour.
            let from = if i == 0 {
                (at - 2 * HOUR).min(current)
            } else {
                at - 2 * HOUR
            };
            let hours = ((at - from) / HOUR).clamp(0, 5);
            for back in (0..=hours).rev() {
                let temp = match (before, s.main.temp) {
                    (Some(a), Some(b)) => Some(b + (a - b) * back as f64 / 3.0),
                    (_, b) => b,
                };
                out.push(Point {
                    t: at - back * HOUR,
                    temp: f(temp),
                    hum: f(s.main.humidity),
                    wind: f(s.wind.as_ref().and_then(|w| w.speed)),
                    dir: f(s.wind.as_ref().and_then(|w| w.deg)),
                    pres: f(s.main.sea_level.or(s.main.pressure)),
                    cloud: f(s.clouds.as_ref().and_then(|c| c.all)),
                    p1: Some(Period {
                        cond: first_cond(&s.weather),
                        mm: third,
                    }),
                    p6: None,
                    c12: None,
                });
            }
        }
    }
    if out.is_empty() {
        return Err("the answer holds no forecast".into());
    }
    out.sort_by_key(|p| p.t);
    out.dedup_by_key(|p| p.t);
    out.truncate(crate::met::MAX_POINTS);
    Ok(out)
}

/// What OpenWeather said in an error's body (`{"cod": 401, "message": "…"}`).
pub fn said(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v["message"].as_str().map(|s| s.chars().take(200).collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn conditions() {
        assert_eq!(cond(211), Some(Cond::Thunderstorm));
        assert_eq!(cond(500), Some(Cond::LightRain));
        assert_eq!(cond(502), Some(Cond::HeavyRain));
        assert_eq!(cond(615), Some(Cond::Sleet));
        assert_eq!(cond(741), Some(Cond::Fog));
        assert_eq!(cond(800), Some(Cond::Clear));
        assert_eq!(cond(804), Some(Cond::Cloudy));
        assert_eq!(cond(999), None);
    }

    #[test]
    fn a_free_forecast_becomes_hours() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let body = br#"{"cod":"200","list":[
          {"dt":1794312000,"main":{"temp":9.0,"humidity":80,"pressure":1012,"sea_level":1015},"weather":[{"id":500}],"clouds":{"all":75},"wind":{"speed":3.5,"deg":220},"rain":{"3h":1.5}},
          {"dt":1794322800,"main":{"temp":12.0,"humidity":70,"pressure":1011},"weather":[{"id":801}],"clouds":{"all":20},"wind":{"speed":2.0,"deg":200}}]}"#;
        // At 11:34, the first step is 12:00: the current hour takes its forecast.
        let now = 1794312000 * SECOND - 26 * 60 * SECOND;
        let p = parse(body, false, &tz, now).unwrap();
        assert_eq!(p.len(), 6);
        assert_eq!(p[0].t, 1794312000 * SECOND - 2 * HOUR);
        assert!(crate::met::covers(&p, now), "the current hour has a forecast");
        assert_eq!(p[2].t, 1794312000 * SECOND);
        assert_eq!(p[2].temp, Some(9.0));
        assert_eq!(p[2].pres, Some(1015.0));
        assert_eq!(p[2].p1.unwrap().mm, Some(0.5));
        assert_eq!(p[2].p1.unwrap().cond, Some(Cond::LightRain));
        // The next step's hours lead up to it, the temperature drawn from the step before.
        assert_eq!(p[3].t, 1794312000 * SECOND + HOUR);
        assert_eq!(p[3].temp, Some(10.0));
        assert_eq!(p[5].t, 1794322800 * SECOND);
        assert_eq!(p[5].temp, Some(12.0));
        assert_eq!(p[4].p1.unwrap().cond, Some(Cond::MostlyClear));
        // Read just after a step's time, the current hour is that step's own.
        let p = parse(body, false, &tz, 1794312000 * SECOND + 10 * 60 * SECOND).unwrap();
        assert!(crate::met::covers(&p, 1794312000 * SECOND + 10 * 60 * SECOND));
        assert!(parse(b"{\"list\": []}", false, &tz, now).is_err());
    }

    #[test]
    fn one_call_hours_then_days() {
        let tz = TimeZone::named("Europe/London").unwrap();
        let body = br#"{"lat":51.517,"lon":-0.134,"current":{"dt":1794315000,"temp":10.2},
          "hourly":[{"dt":1794312000,"temp":10.0,"humidity":75,"pressure":1014,"clouds":40,"wind_speed":2.5,"wind_deg":180,"weather":[{"id":802}]},
                    {"dt":1794315600,"temp":11.0,"humidity":72,"pressure":1014,"clouds":60,"wind_speed":3.0,"wind_deg":190,"weather":[{"id":501}],"rain":{"1h":0.8}}],
          "daily":[{"dt":1794394800,"temp":{"min":4.0,"max":13.5},"humidity":70,"pressure":1016,"clouds":90,"wind_speed":4.0,"wind_deg":250,"weather":[{"id":601}],"snow":2.0}]}"#;
        let p = parse(body, true, &tz, 0).unwrap();
        assert_eq!(p.len(), 4);
        assert_eq!(p[1].p1.unwrap().mm, Some(0.8));
        assert_eq!(p[2].temp, Some(4.0));
        assert_eq!(p[2].c12, Some(Cond::Snow));
        assert_eq!(p[3].temp, Some(13.5));
        assert_eq!(p[3].p6.unwrap().mm, Some(1.0));
        let r = request("https://api.openweathermap.org", 51.5169, -0.1342, "KEY", true);
        assert!(r.url.ends_with(
            "/data/3.0/onecall?lat=51.517&lon=-0.134&units=metric&exclude=minutely,alerts&appid=KEY"
        ));
        assert!(r.private);
        assert_eq!(
            said(br#"{"cod":401,"message":"Invalid API key."}"#).as_deref(),
            Some("Invalid API key.")
        );
    }
}
