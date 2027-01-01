//! The simulated weather at an event's place (`weather.forecast`), so that
//! the core's `GET /calendar/forecast` can be tried without the internet.
//! With households it is the weather of the one nearest to the point, hour
//! by hour as its weather device tells it. Without them it is made up from
//! the point and the time, in MET Norway's steps (hourly for 60 hours from
//! the current hour, then six-hourly, nine days in all). Nothing is kept.

use homesm_base::time::{DAY, HOUR, now_ms};
use homesm_house::House;
use homesm_protocol::{ForecastPoint, RpcError, WeatherForecast, WeatherForecastParams, code};

use crate::ahead::{condition, hour_of, tenth};
use crate::living::Household;
use crate::plan::metres;

/// How far the made-up forecast reaches from the current hour.
const REACH: i64 = 9 * DAY;
/// Hours stepped one by one before the six-hourly steps.
const HOURLY: i64 = 60;

/// The answer to a request the kit has checked: the weather of the nearest
/// of the households, or a made-up one where there are none.
pub(crate) fn at(p: &WeatherForecastParams, homes: &[Household]) -> Result<WeatherForecast, RpcError> {
    let far = |h: &Household| {
        let at = h.house.params();
        metres((p.latitude, p.longitude), (at.latitude, at.longitude))
    };
    match homes.iter().min_by(|a, b| far(a).total_cmp(&far(b))) {
        Some(h) => of_house(&h.house, p),
        None => forecast(p),
    }
}

/// The hours of a household's weather that overlap the span asked for.
fn of_house(house: &House, p: &WeatherForecastParams) -> Result<WeatherForecast, RpcError> {
    let (from, to) = p.span().map_err(|e| RpcError::new(code::INVALID_PARAMS, e))?;
    let first = from.div_euclid(HOUR);
    let points: Vec<ForecastPoint> = (first..to.div_euclid(HOUR) + 1)
        .map(|h| h * HOUR)
        .take_while(|t| *t < to)
        .take(WeatherForecast::MAX_POINTS)
        .map(|t| {
            let w = hour_of(house, t);
            ForecastPoint::new(t, t + HOUR, condition(&w))
                .temperature(Some(tenth(w.outdoor)))
                .precipitation(Some(tenth(w.rain)))
                .wind_speed(Some(tenth(w.wind)))
        })
        .collect();
    let until = (first + points.len() as i64) * HOUR;
    Ok(WeatherForecast::new(points, until))
}

/// A forecast made up from the point and the time.
fn forecast(p: &WeatherForecastParams) -> Result<WeatherForecast, RpcError> {
    let (from, to) = p.span().map_err(|e| RpcError::new(code::INVALID_PARAMS, e))?;
    let start = now_ms().div_euclid(HOUR) * HOUR;
    let until = start + REACH;
    // Warmer towards the equator, a day's swing around the afternoon.
    let base = 24.0 - p.latitude.abs() * 0.3;
    let mut points = Vec::new();
    let mut t = start;
    while t < until && points.len() < WeatherForecast::MAX_POINTS {
        let len = if t < start + HOURLY * HOUR { HOUR } else { 6 * HOUR };
        let ends = (t + len).min(until);
        if ends > from && t < to {
            let hour = t.rem_euclid(DAY) / HOUR;
            let temp = base - (hour as f64 - 14.0).abs() * 0.5;
            let wet = (t / HOUR).rem_euclid(7) == 0;
            let (cond, mm) = if wet {
                ("light_rain", 0.4 * (len / HOUR) as f64)
            } else {
                ("partly_cloudy", 0.0)
            };
            points.push(
                ForecastPoint::new(t, ends, cond)
                    .temperature(Some((temp * 10.0).round() / 10.0))
                    .precipitation(Some((mm * 10.0).round() / 10.0))
                    .wind_speed(Some(2.5)),
            );
        }
        t = ends;
    }
    Ok(WeatherForecast::new(points, until))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn hours_then_six_hours_to_nine_days() {
        let now = now_ms();
        let p = WeatherForecastParams::new(51.51, -0.13, now, now + 10 * DAY);
        let f = forecast(&p).unwrap();
        assert!(f.points.len() > HOURLY as usize);
        let len = |i: usize| {
            homesm_base::time::parse_rfc3339(&f.points[i].ends).unwrap()
                - homesm_base::time::parse_rfc3339(&f.points[i].starts).unwrap()
        };
        assert_eq!(len(0), HOUR);
        assert_eq!(len(f.points.len() - 1), 6 * HOUR);
        let until = homesm_base::time::parse_rfc3339(&f.until).unwrap();
        assert!(until > now + 8 * DAY && until <= now + 9 * DAY + HOUR);
    }
}
