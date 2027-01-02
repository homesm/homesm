//! What simulated online services say of the hours and days ahead: the
//! electricity's hourly price, and in a household its weather and what the
//! sun will give. The parts are named as the online module names them:
//! `now`, `hour_1`, `hour_2` …, `today`, `tomorrow`, `day_2` …, each with
//! when it `starts`.
//!
//! Everything is worked out from the clock, the seed and the household, so
//! an hour is told the same whenever it is asked for, and it comes as told.

use homesm_base::Data;
use homesm_base::sun::elevation;
use homesm_base::time::{HOUR, MINUTE, SECOND, format_rfc3339, weekday};
use homesm_base::tz::TimeZone;
use homesm_house::{House, Weather, What};

use crate::behave::Rng;
use crate::types::DeviceType;

/// The hours ahead that have a price, as many as the online module's.
pub const PRICE_HOURS: i64 = 36;
/// The hours of weather, and of sun, and the days of weather with today.
const WEATHER_HOURS: i64 = 12;
const SUN_HOURS: i64 = 48;
const WEATHER_DAYS: i64 = 7;
/// The day-ahead market's days and hours are those of Great Britain.
const MARKET_ZONE: &str = "Europe/London";
/// What a kilowatt-hour costs in each hour of a working day, in pounds with
/// everything on it: cheap at night and around noon, dear from four to seven.
const DAY: [f64; 24] = [
    0.142, 0.136, 0.132, 0.134, 0.142, 0.158, 0.178, 0.206, 0.214, 0.198, 0.178, 0.160, 0.150, 0.148, 0.156,
    0.184, 0.292, 0.314, 0.306, 0.238, 0.216, 0.204, 0.196, 0.188,
];

/// One value of one part; null when it is not known.
pub type Value = (String, &'static str, Data);

/// A number from 0 to 1 that is always the same for the same seed, use and number.
pub fn unit(seed: u64, of: u64, n: i64) -> f64 {
    Rng::new(seed ^ of.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (n as u64).wrapping_mul(0xd6e8_feb8_6659_fd93))
        .unit()
}

/// The parts of a type that looks ahead, with their labels.
pub fn hour_parts(hours: i64) -> Vec<(String, String)> {
    let mut out = vec![("now".to_owned(), "Now".to_owned())];
    out.extend((1..=hours).map(|k| {
        let label = if k == 1 {
            "In 1 hour".to_owned()
        } else {
            format!("In {k} hours")
        };
        (format!("hour_{k}"), label)
    }));
    out
}

/// The price of the hour that holds `t`, in pounds a kilowatt-hour.
fn price(seed: u64, zone: &TimeZone, t: i64) -> f64 {
    let day = zone.local_day(t);
    let hour = ((t - zone.at_day_time(day, 0)) / HOUR).clamp(0, 23) as usize;
    let free = matches!(weekday(day), 0 | 6);
    let of_day = (if free { 0.86 } else { 1.0 }) * (0.84 + 0.36 * unit(seed, 1, day));
    let of_hour = 0.96 + 0.08 * unit(seed, 2, t.div_euclid(HOUR));
    DAY[hour] * of_day * of_hour
}

fn rounded(v: f64) -> Data {
    Data::Number((v * 10_000.0).round() / 10_000.0)
}

/// Every value of the electricity's price at `now`: the running quarter
/// hour's, and that of each hour to the end of tomorrow; the hours after it
/// have none, as their auction is still to come.
pub fn prices(seed: u64, now: i64) -> Vec<Value> {
    let zone = TimeZone::named(MARKET_ZONE).unwrap_or_else(TimeZone::utc);
    let end = zone.at_day_time(zone.local_day(now) + 2, 0);
    let hour = now.div_euclid(HOUR) * HOUR;
    let quarter = now.div_euclid(15 * MINUTE) * 15 * MINUTE;
    let mut out = Vec::new();
    for (k, (part, _)) in (0..).zip(hour_parts(PRICE_HOURS)) {
        let (starts, pounds) = if k == 0 {
            // A quarter hour is a little beside its hour.
            let beside = 0.97 + 0.06 * unit(seed, 3, quarter / (15 * MINUTE));
            (quarter, price(seed, &zone, now) * beside)
        } else {
            let t = hour + k * HOUR;
            (t, price(seed, &zone, t))
        };
        let known = starts < end;
        out.push((
            part.clone(),
            "price",
            if known { rounded(pounds) } else { Data::Null },
        ));
        out.push((
            part.clone(),
            "starts",
            if known {
                Data::Text(format_rfc3339(starts))
            } else {
                Data::Null
            },
        ));
        out.push((part, "currency", Data::Text("GBP".into())));
    }
    out
}

/// The parts of a household's weather, with their labels.
pub fn weather_parts() -> Vec<(String, String)> {
    let mut out = hour_parts(WEATHER_HOURS);
    out.extend((0..WEATHER_DAYS).map(day_part));
    out
}

/// The parts of a household's solar forecast, with their labels.
pub fn sun_parts() -> Vec<(String, String)> {
    let mut out = hour_parts(SUN_HOURS);
    out.extend((0..2).map(day_part));
    out
}

fn day_part(d: i64) -> (String, String) {
    match d {
        0 => ("today".into(), "Today".into()),
        1 => ("tomorrow".into(), "Tomorrow".into()),
        d => (format!("day_{d}"), format!("In {d} days")),
    }
}

/// Less rain than this in an hour, in mm, is none.
pub const DRY: f64 = 0.05;

/// What the sky does, from its clouds, its rain and how warm it is.
pub fn condition(w: &Weather) -> &'static str {
    match (w.rain, w.outdoor) {
        (r, t) if r >= DRY && t < 0.8 => match r {
            r if r < 0.6 => "light_snow",
            r if r < 2.5 => "snow",
            _ => "heavy_snow",
        },
        (r, t) if r >= DRY && t < 2.2 => "sleet",
        (r, t) if r >= 3.0 && t > 19.0 => "thunderstorm",
        (r, _) if r >= 4.0 => "heavy_rain",
        (r, _) if r >= 0.8 => "rain",
        (r, _) if r >= DRY => "light_rain",
        _ => match w.cloud {
            c if c > 84.0 && w.humidity > 95.0 && w.wind < 1.6 => "fog",
            c if c < 14.0 => "clear",
            c if c < 38.0 => "mostly_clear",
            c if c < 76.0 => "partly_cloudy",
            _ => "cloudy",
        },
    }
}

/// A figure as a forecast tells it.
pub fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn tenths(v: f64) -> Data {
    Data::Number(tenth(v))
}

fn starts(t: i64) -> Data {
    Data::Text(format_rfc3339(t))
}

/// An hour's weather: how it is in its middle, with all of its rain.
pub fn hour_of(house: &House, start: i64) -> Weather {
    let mut w = house.weather(start + HOUR / 2);
    w.rain = (0..4)
        .map(|q| house.weather(start + q * HOUR / 4 + HOUR / 8).rain)
        .sum::<f64>()
        / 4.0;
    w
}

/// A day of a household's weather, as its weather device tells it.
pub struct Today {
    pub condition: &'static str,
    pub high: f64,
    pub low: f64,
}

/// The day that `now` is in.
pub fn today(house: &House, now: i64) -> Today {
    let zone = &house.params().zone;
    let day = zone.local_day(now);
    let of = day_of(house, zone.at_day_time(day, 0), zone.at_day_time(day + 1, 0));
    Today {
        condition: of.condition,
        high: tenth(of.high),
        low: tenth(of.low),
    }
}

struct Day {
    condition: &'static str,
    high: f64,
    low: f64,
    rain: f64,
    wind: f64,
}

/// The weather from one midnight to the next.
fn day_of(house: &House, from: i64, to: i64) -> Day {
    let hours: Vec<Weather> = (0..(to - from) / HOUR)
        .map(|h| hour_of(house, from + h * HOUR))
        .collect();
    let most = |f: fn(&Weather) -> f64| hours.iter().map(f).fold(f64::MIN, f64::max);
    let rain: f64 = hours.iter().map(|w| w.rain).sum();
    // A day is named by its rain when it has some worth an umbrella,
    // otherwise by the clouds of its light hours.
    let light = hours.get(7..19).unwrap_or(&hours);
    let mean = |f: fn(&Weather) -> f64| light.iter().map(f).sum::<f64>() / light.len().max(1) as f64;
    let whole = Weather {
        outdoor: mean(|w| w.outdoor),
        cloud: mean(|w| w.cloud),
        humidity: mean(|w| w.humidity),
        wind: mean(|w| w.wind),
        rain: if rain >= 1.0 { rain / 6.0 } else { 0.0 },
        ..house.weather(from)
    };
    Day {
        condition: condition(&whole),
        high: most(|w| w.outdoor),
        low: hours.iter().map(|w| w.outdoor).fold(f64::MAX, f64::min),
        rain,
        wind: most(|w| w.wind),
    }
}

/// Every value of a household's weather at `now`.
fn weather(house: &House, now: i64) -> Vec<Value> {
    let p = house.params();
    let light = |t: i64| Data::Bool(elevation(t, p.latitude, p.longitude) > -0.8);
    let hour = now.div_euclid(HOUR) * HOUR;
    let mut out = Vec::new();
    let w = Weather {
        rain: hour_of(house, now).rain,
        ..house.weather(now)
    };
    for (value, data) in [
        ("condition", Data::Text(condition(&w).into())),
        ("temperature", tenths(w.outdoor)),
        ("humidity", Data::Number(w.humidity.round())),
        ("wind_speed", tenths(w.wind)),
        ("wind_direction", Data::Number(w.wind_from.round())),
        ("pressure", tenths(w.pressure)),
        ("precipitation", tenths(w.rain)),
        ("cloud_cover", Data::Number(w.cloud.round())),
        ("daylight", light(now)),
    ] {
        out.push(("now".to_owned(), value, data));
    }
    for k in 1..=WEATHER_HOURS {
        let t = hour + k * HOUR;
        let w = hour_of(house, t);
        for (value, data) in [
            ("starts", starts(t)),
            ("condition", Data::Text(condition(&w).into())),
            ("temperature", tenths(w.outdoor)),
            ("precipitation", tenths(w.rain)),
            ("wind_speed", tenths(w.wind)),
            ("daylight", light(t + HOUR / 2)),
        ] {
            out.push((format!("hour_{k}"), value, data));
        }
    }
    let today = p.zone.local_day(now);
    for d in 0..WEATHER_DAYS {
        let (from, to) = (
            p.zone.at_day_time(today + d, 0),
            p.zone.at_day_time(today + d + 1, 0),
        );
        let day = day_of(house, from, to);
        for (value, data) in [
            ("starts", starts(from)),
            ("condition", Data::Text(day.condition.into())),
            ("temperature_max", tenths(day.high)),
            ("temperature_min", tenths(day.low)),
            ("precipitation", tenths(day.rain)),
            ("wind_speed", tenths(day.wind)),
        ] {
            out.push((day_part(d).0, value, data));
        }
    }
    out
}

/// What a forecast says the roof gives in the hour that begins at `t`, in
/// Wh, which is its mean power in W: what it will give, a few percent out.
fn expected(house: &House, t: i64) -> f64 {
    let p = house.params();
    let of_day = 0.94 + 0.12 * unit(p.seed, 71, p.zone.local_day(t));
    let of_hour = 0.95 + 0.1 * unit(p.seed, 72, t.div_euclid(HOUR));
    house.span(t, t + HOUR).sums.get(What::Solar) * of_day * of_hour
}

/// Every value of a household's solar forecast at `now`.
fn sun(house: &House, now: i64) -> Vec<Value> {
    let zone = &house.params().zone;
    let whole = |v: f64| Data::Number(v.round());
    let hour = now.div_euclid(HOUR) * HOUR;
    let today = zone.local_day(now);
    let first = zone.at_day_time(today, 0);
    // Every hour that is asked for, once: today's from midnight on.
    let last = (hour + SUN_HOURS * HOUR).max(zone.at_day_time(today + 2, 0));
    let hours: Vec<(i64, f64)> = (0..=(last - first) / HOUR)
        .map(|h| first + h * HOUR)
        .map(|t| (t, expected(house, t)))
        .collect();
    let of = |t: i64| hours.iter().find(|h| h.0 == t).map_or(0.0, |h| h.1);
    let mut out = vec![("now".to_owned(), "power", whole(of(hour)))];
    for k in 1..=SUN_HOURS {
        let t = hour + k * HOUR;
        out.push((format!("hour_{k}"), "starts", starts(t)));
        out.push((format!("hour_{k}"), "power", whole(of(t))));
    }
    for d in 0..2 {
        let (from, to) = (zone.at_day_time(today + d, 0), zone.at_day_time(today + d + 1, 0));
        let day = || hours.iter().filter(|h| (from..to).contains(&h.0));
        let part = day_part(d).0;
        out.push((part.clone(), "energy", whole(day().map(|h| h.1).sum())));
        if d == 0 {
            // Of the running hour, what is left of it.
            let left = (hour + HOUR - now) as f64 / HOUR as f64;
            let still: f64 = of(hour) * left + day().filter(|h| h.0 > hour).map(|h| h.1).sum::<f64>();
            out.push((part.clone(), "energy_remaining", whole(still)));
        }
        let best = day()
            .copied()
            .fold((from, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        out.push((part.clone(), "peak_power", whole(best.1)));
        let at = if best.1 > 0.0 {
            starts(best.0 + HOUR / 2)
        } else {
            Data::Null
        };
        out.push((part, "peak_at", at));
    }
    out
}

/// Every value a device that looks ahead has at `now`; none for another
/// type, or for weather outside a household.
pub fn values(ty: DeviceType, seed: u64, now: i64, house: Option<&House>) -> Vec<Value> {
    // A service's figures are those of the quarter, whenever it is asked.
    let now = now.div_euclid(15 * MINUTE) * 15 * MINUTE;
    match (ty, house) {
        (DeviceType::ElectricityPrice, _) => prices(seed, now),
        (DeviceType::Weather, Some(h)) => weather(h, now),
        (DeviceType::SolarForecast, Some(h)) => sun(h, now),
        _ => Vec::new(),
    }
}

/// How long after `now` they change next: a second into the next quarter
/// hour, so that the clock is surely past it.
pub fn next_ms(now: i64) -> i64 {
    (now.div_euclid(15 * MINUTE) + 1) * 15 * MINUTE + SECOND - now
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::parse_rfc3339;

    fn get(v: &[Value], part: &str, value: &str) -> Data {
        v.iter()
            .find(|(p, n, _)| p == part && *n == value)
            .unwrap()
            .2
            .clone()
    }

    #[test]
    fn today_and_tomorrow_have_prices_and_the_day_after_has_none() {
        let now = parse_rfc3339("2026-12-30T12:20:00Z").unwrap();
        let v = prices(7, now);
        assert_eq!(v.len(), 3 * 37);
        assert_eq!(
            get(&v, "now", "starts"),
            Data::Text("2026-12-30T12:15:00.000Z".into())
        );
        assert_eq!(
            get(&v, "hour_1", "starts"),
            Data::Text("2026-12-30T13:00:00.000Z".into())
        );
        // Tomorrow ends at midnight, 36 hours after this one began.
        assert_eq!(
            get(&v, "hour_35", "starts"),
            Data::Text("2026-12-31T23:00:00.000Z".into())
        );
        assert_eq!(get(&v, "hour_36", "price"), Data::Null);
        for k in 1..=35 {
            let p = get(&v, &format!("hour_{k}"), "price").as_f64().unwrap();
            assert!((0.09..0.40).contains(&p), "{p}");
        }
        assert_eq!(get(&v, "now", "currency"), Data::Text("GBP".into()));
    }

    #[test]
    fn an_hour_keeps_its_price_as_it_comes_nearer() {
        let t = parse_rfc3339("2026-12-30T12:20:00Z").unwrap();
        let (early, late) = (prices(7, t), prices(7, t + 5 * HOUR));
        assert_eq!(get(&early, "hour_9", "price"), get(&late, "hour_4", "price"));
        assert_eq!(get(&early, "hour_9", "starts"), get(&late, "hour_4", "starts"));
        // The night is cheaper than the evening before it.
        let (evening, night) = (get(&early, "hour_5", "price"), get(&early, "hour_14", "price"));
        assert!(night.as_f64() < evening.as_f64());
        assert_eq!(next_ms(t), 10 * MINUTE + SECOND);
    }

    fn number(v: &[Value], part: &str, value: &str) -> f64 {
        get(v, part, value).as_f64().unwrap()
    }

    fn house() -> House {
        House::new(homesm_house::Params::of(
            homesm_house::Kind::Family,
            parse_rfc3339("2026-06-01T00:00:00Z").unwrap(),
        ))
    }

    /// Half a day of hours and a week of days, each day's highest and lowest
    /// as its hours have them, and what an hour is said to be it becomes.
    #[test]
    fn the_weather_ahead_agrees_with_itself() {
        let h = house();
        let t = parse_rfc3339("2026-12-30T05:00:00Z").unwrap();
        let v = values(DeviceType::Weather, 7, t, Some(&h));
        let mut seen = std::collections::HashSet::new();
        for d in 0..WEATHER_DAYS {
            let part = day_part(d).0;
            let (max, min) = (
                number(&v, &part, "temperature_max"),
                number(&v, &part, "temperature_min"),
            );
            assert!(max > min, "{part}: {min} to {max}");
            assert!((0.0..120.0).contains(&number(&v, &part, "precipitation")));
            seen.insert(get(&v, &part, "condition").as_str().unwrap().to_owned());
        }
        assert!(seen.len() > 1, "every day is {seen:?}");
        // The hours of today that are still to come.
        let today = day_part(0).0;
        for k in 1..=WEATHER_HOURS {
            let at = number(&v, &format!("hour_{k}"), "temperature");
            assert!(at <= number(&v, &today, "temperature_max"));
            assert!(at >= number(&v, &today, "temperature_min"));
        }
        let later = values(DeviceType::Weather, 7, t + 6 * HOUR, Some(&h));
        for (value, part) in [
            ("temperature", "hour_4"),
            ("condition", "hour_4"),
            ("starts", "hour_4"),
        ] {
            assert_eq!(get(&v, "hour_10", value), get(&later, part, value));
        }
        // Night at 06:00, day at noon.
        assert_eq!(get(&v, "now", "daylight"), Data::Bool(false));
        assert_eq!(get(&later, "now", "daylight"), Data::Bool(true));
    }

    /// The sun's forecast: nothing at night, the day's energy that of its
    /// hours, what is left of it falling to nothing by the evening, and near
    /// what the roof then gives.
    #[test]
    fn the_solar_forecast_is_near_what_the_roof_gives() {
        let h = house();
        let night = parse_rfc3339("2026-07-10T23:20:00Z").unwrap();
        let v = values(DeviceType::SolarForecast, 7, night, Some(&h));
        assert_eq!(number(&v, "now", "power"), 0.0);
        let (today, tomorrow) = (day_part(0).0, day_part(1).0);
        // 23:20 UTC is 00:20 there: a whole day lies ahead.
        let whole = number(&v, &today, "energy");
        let hours: f64 = (1..24).map(|k| number(&v, &format!("hour_{k}"), "power")).sum();
        assert!((whole - hours).abs() < 30.0, "{whole} and {hours}");
        assert!((number(&v, &today, "energy_remaining") - whole).abs() < 2.0);
        assert!(number(&v, &tomorrow, "energy") > 0.0);
        let from = parse_rfc3339("2026-07-09T23:00:00Z").unwrap() + 24 * HOUR;
        let made = h.span(from, from + 24 * HOUR).sums.get(What::Solar);
        assert!((whole / made - 1.0).abs() < 0.15, "{whole} of {made}");
        let evening = values(DeviceType::SolarForecast, 7, night + 22 * HOUR, Some(&h));
        assert_eq!(number(&evening, &today, "energy"), whole);
        assert!(number(&evening, &today, "energy_remaining") < whole / 50.0);
        assert!(number(&v, &today, "peak_power") > 1000.0);
    }
}
