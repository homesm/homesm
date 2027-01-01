//! The weather of the house: outdoor temperature, cloud cover and sun as
//! pure functions of time, from smooth noise around the climate's means.

use homesm_base::sun;
use homesm_base::time::{DAY, HOUR, MINUTE, days_from_civil};

/// The means a place's weather moves around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Climate {
    /// Mean of the year in °C, and how far summer and winter are from it.
    pub mean: f64,
    pub season: f64,
    /// Half the way from a day's lowest to its highest under a clear sky, in summer and in winter.
    pub day_summer: f64,
    pub day_winter: f64,
    /// Mean cloud cover, 0 to 1, in summer and in winter.
    pub cloud_summer: f64,
    pub cloud_winter: f64,
    /// How much colder the middle of January is than the season alone.
    pub january: f64,
    /// How far a warm or cold spell of some days goes from the season, in °C.
    pub spells: f64,
    /// The usual wind in m/s: from a third of it to twice as much blows.
    pub wind: f64,
    /// How hard it rains when it does, against 3 mm an hour at most.
    pub rain: f64,
}

impl Climate {
    /// London: mild and often grey, seldom frost, seldom very hot.
    pub fn london() -> Climate {
        Climate {
            mean: 11.9,
            season: 6.9,
            day_summer: 7.4,
            day_winter: 4.6,
            cloud_summer: 0.51,
            cloud_winter: 0.70,
            january: -0.6,
            spells: 2.8,
            wind: 3.6,
            rain: 0.4,
        }
    }

    /// A lake among the hills of Wales at 150 m: cooler, wetter, with snow
    /// on some days of the winter.
    pub fn welsh_lake() -> Climate {
        Climate {
            mean: 9.0,
            season: 6.6,
            day_summer: 6.6,
            day_winter: 4.2,
            cloud_summer: 0.62,
            cloud_winter: 0.76,
            january: -2.4,
            spells: 4.2,
            wind: 3.2,
            rain: 0.55,
        }
    }
}

/// The weather at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weather {
    /// °C.
    pub outdoor: f64,
    /// Cloud cover, 0 (clear) to 100 %.
    pub cloud: f64,
    /// Relative humidity in %.
    pub humidity: f64,
    /// Rain or snow in mm an hour.
    pub rain: f64,
    /// m/s, and where it comes from in degrees.
    pub wind: f64,
    pub wind_from: f64,
    /// hPa at sea level.
    pub pressure: f64,
    /// What the sun gives on a roof that faces south, W for each m².
    pub sun: f64,
}

/// What the grid's power is made of at one instant, by the weather.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridMix {
    /// Wind, sun, biomass and water, in %.
    pub renewable: f64,
    /// Those and nuclear power, in %.
    pub fossil_free: f64,
    /// g of CO₂ for each kWh.
    pub intensity: f64,
}

/// Noise of its own for each use of it.
#[derive(Clone, Copy)]
enum Of {
    Warm = 1,
    Warmer,
    Regime,
    Hours,
    Passing,
    Shade,
    Wind,
    Pressure,
    Rain,
    Steady,
    Nuclear,
    Gust,
}

/// A number from 0 to 1, always the same for the same three.
pub(crate) fn unit(seed: u64, salt: u64, n: i64) -> f64 {
    let mut x = seed
        .wrapping_add(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add((n as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// Noise between -1 and 1 that moves smoothly with `x`, a new value at every whole number.
fn smooth(seed: u64, of: Of, x: f64) -> f64 {
    let i = x.floor();
    let f = x - i;
    let u = f * f * (3.0 - 2.0 * f);
    let (a, b) = (
        unit(seed, 1000 + of as u64, i as i64),
        unit(seed, 1000 + of as u64, i as i64 + 1),
    );
    (a + (b - a) * u) * 2.0 - 1.0
}

/// Days since the warmest day of a year, 22 July, with its part.
fn season_days(t: i64) -> f64 {
    let warmest = days_from_civil(2024, 7, 22) as f64;
    (t as f64 / DAY as f64 - warmest).rem_euclid(365.2425)
}

/// 1 in the middle of the summer, -1 in the middle of the winter.
fn season(t: i64) -> f64 {
    (season_days(t) / 365.2425 * std::f64::consts::TAU).cos()
}

/// The hour of the day by the sun, 0 to 24: noon when it is highest.
fn solar_hour(t: i64, longitude: f64) -> f64 {
    (t as f64 / HOUR as f64 + longitude / 15.0).rem_euclid(24.0)
}

/// Where the temperature is between a day's lowest (-1, at dawn) and its highest (1, at three).
fn of_day(hour: f64) -> f64 {
    let pi = std::f64::consts::PI;
    if (5.5..15.0).contains(&hour) {
        -(pi * (hour - 5.5) / 9.5).cos()
    } else {
        (pi * (hour - 15.0).rem_euclid(24.0) / 14.5).cos()
    }
}

/// Cloud cover from 0 to 1.
pub(crate) fn cloud(c: &Climate, seed: u64, t: i64) -> f64 {
    let s = (season(t) + 1.0) / 2.0;
    let mean = c.cloud_winter + (c.cloud_summer - c.cloud_winter) * s;
    let hours = t as f64 / HOUR as f64;
    let v = mean
        + 0.52 * smooth(seed, Of::Regime, hours / 24.0 / 2.1)
        + 0.26 * smooth(seed, Of::Hours, hours / 4.3)
        + 0.10 * smooth(seed, Of::Passing, hours / 1.1);
    v.clamp(0.0, 1.0)
}

/// The mean temperature around a time, without the hour of the day.
pub(crate) fn mean(c: &Climate, seed: u64, t: i64) -> f64 {
    let days = t as f64 / DAY as f64;
    let from_january = season_days(t) - 178.0;
    c.mean
        + c.season * season(t)
        + c.january * (-(from_january / 14.0).powi(2)).exp()
        + c.spells * smooth(seed, Of::Warm, days / 5.0)
        + 1.8 * smooth(seed, Of::Warmer, days / 1.9)
}

/// Whether a day is one to heat on, by its noon.
pub(crate) fn heats(c: &Climate, seed: u64, noon: i64) -> bool {
    // Two months either side of the warmest day.
    season(noon) < 0.5 && mean(c, seed, noon) < 14.0
}

/// How warm a lived-in room is that is not heated.
pub(crate) fn unheated(c: &Climate, seed: u64, longitude: f64, t: i64) -> f64 {
    let of_the_day = 0.4 * of_day(solar_hour(t - 3 * HOUR, longitude));
    (mean(c, seed, t) + 4.5).clamp(20.0, 25.0) + of_the_day
}

/// The outdoor temperature under a cloud cover.
pub(crate) fn outdoor(c: &Climate, seed: u64, longitude: f64, t: i64, cloud: f64) -> f64 {
    let s = (season(t) + 1.0) / 2.0;
    let swing = c.day_winter + (c.day_summer - c.day_winter) * s;
    let clouded = 1.0 - 0.7 * cloud;
    // Clouds cool a summer's day and keep a winter's warm.
    let by_cloud = (cloud - 0.5) * (2.5 - 5.0 * s);
    mean(c, seed, t) + by_cloud + swing * clouded * of_day(solar_hour(t, longitude))
}

/// What a clear sky gives a roof tilted 30° to the south, in W for each m².
/// The roof sees the sun by its height, and by how near it is to the day's
/// highest, `noon` (degrees): a low sun in summer is behind the roof.
pub(crate) fn clear_sun(height: f64, noon: f64) -> f64 {
    if height <= 0.0 || noon <= 0.0 {
        return 0.0;
    }
    let rad = std::f64::consts::PI / 180.0;
    let (sin, cos) = (height * rad).sin_cos();
    let air = 1.0 / (sin + 0.505_72 * (height + 6.079_95).powf(-1.636_4));
    let direct = 1353.0 * 0.7f64.powf(air.powf(0.678));
    let facing = (height / noon).clamp(0.0, 1.0);
    let (tilt_sin, tilt_cos) = (30.0 * rad).sin_cos();
    direct * (sin * tilt_cos + cos * tilt_sin * facing).max(0.0) + 0.1 * direct * sin
}

/// The sun's height at solar noon of the day around `t`.
pub(crate) fn noon_height(latitude: f64, longitude: f64, t: i64) -> f64 {
    let noon = t + ((12.0 - solar_hour(t, longitude)) * HOUR as f64) as i64;
    sun::elevation(noon, latitude, longitude)
}

/// How much of the sun gets through the clouds, with the ones that pass.
pub(crate) fn through(seed: u64, t: i64, cloud: f64) -> f64 {
    let broken = (4.0 * cloud * (1.0 - cloud)).clamp(0.0, 1.0);
    let passing = 0.24 * broken * smooth(seed, Of::Shade, t as f64 / MINUTE as f64 / 8.0);
    ((1.0 - 0.88 * cloud.powf(1.6)) * (1.0 + passing)).clamp(0.05, 1.0)
}

/// Everything about the weather at `t`.
pub(crate) fn weather(c: &Climate, seed: u64, latitude: f64, longitude: f64, t: i64) -> Weather {
    let cover = cloud(c, seed, t);
    let outdoor = outdoor(c, seed, longitude, t, cover);
    let s = season(t);
    let hours = t as f64 / HOUR as f64;
    let from_mean = outdoor - mean(c, seed, t);
    let humidity = 72.0 - 7.0 * s + 22.0 * (cover - 0.5) - 3.0 * from_mean;
    let wet =
        ((cover - 0.88) / 0.12).max(0.0) * (0.5 + 0.5 * smooth(seed, Of::Rain, hours / 1.3)) * 3.0 * c.rain;
    let height = sun::elevation(t, latitude, longitude);
    let sun = clear_sun(height, noon_height(latitude, longitude, t)) * through(seed, t, cover);
    Weather {
        outdoor,
        cloud: cover * 100.0,
        humidity: humidity.clamp(22.0, 99.0),
        rain: if wet < 0.1 { 0.0 } else { wet },
        wind: c.wind
            * (1.0
                + 0.66 * smooth(seed, Of::Wind, hours / 7.0)
                + 0.24 * smooth(seed, Of::Gust, hours / 41.0)),
        wind_from: (200.0 + 150.0 * smooth(seed, Of::Wind, hours / 31.0)).rem_euclid(360.0),
        pressure: 1016.0 + 10.0 * smooth(seed, Of::Pressure, hours / 80.0) - 4.0 * (cover - 0.5),
        sun,
    }
}

/// The grid of Great Britain: wind most of all, with the sun at noon and some
/// biomass day and night; gas when it is still and dark, and more of it in
/// the cold months.
pub(crate) fn grid_mix(seed: u64, t: i64, now: &Weather) -> GridMix {
    let hours = t as f64 / HOUR as f64;
    let sun = (now.sun / 800.0).clamp(0.0, 1.0);
    let wind = (now.wind / 7.0).clamp(0.0, 1.0);
    let steady = 13.0 + 3.0 * season(t) + 2.0 * smooth(seed, Of::Steady, hours / 31.0);
    let renewable = steady + 30.0 * sun + 48.0 * wind;
    let fossil_free = (renewable + 17.0 + 1.5 * smooth(seed, Of::Nuclear, hours / 11.0)).min(97.0);
    GridMix {
        renewable,
        fossil_free,
        intensity: (100.0 - fossil_free) * 3.4 + 8.0,
    }
}
