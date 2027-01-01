//! How simulated values move: the random source and the curves.

use std::time::Duration;

use homesm_base::Data;
use homesm_base::time::{DAY, HOUR};

/// A small random source (SplitMix64): enough for a simulation, and
/// repeatable from a seed.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    /// A seed from the system's random source and the clock.
    pub fn seed() -> u64 {
        let mut h: u64 = homesm_base::time::now_ms() as u64 ^ 0x9e37_79b9_7f4a_7c15;
        for b in homesm_base::ids::random(13).bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        h
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// The wait until the next of events that happen `per_hour` times an
    /// hour at random (an exponential distribution), at least one second.
    pub fn wait(&mut self, per_hour: f64) -> Option<Duration> {
        if per_hour <= 0.0 || !per_hour.is_finite() {
            return None;
        }
        let mean_s = 3600.0 / per_hour;
        let u = 1.0 - self.unit(); // (0, 1]
        Some(secs((-u.ln() * mean_s).max(1.0)))
    }
}

/// The longest wait any timer of the simulation is set for.
pub const LONGEST: f64 = 30.0 * 86_400.0;

/// Seconds as a duration, safe for any number a file may hold: not a number
/// and negatives give zero, and nothing is longer than [`LONGEST`].
pub fn secs(s: f64) -> Duration {
    if s.is_finite() && s > 0.0 {
        Duration::from_secs_f64(s.min(LONGEST))
    } else {
        Duration::ZERO
    }
}

/// The solar hour (0-24) at a longitude: noon is when the sun is highest.
pub fn solar_hour(utc_ms: i64, longitude: f64) -> f64 {
    let h = utc_ms.rem_euclid(DAY) as f64 / HOUR as f64 + longitude / 15.0;
    h.rem_euclid(24.0)
}

/// A value over the day: `max` at `peak_hour`, `min` twelve hours away.
pub fn daily(min: f64, max: f64, peak_hour: f64, utc_ms: i64, longitude: f64) -> f64 {
    let h = solar_hour(utc_ms, longitude);
    let mid = (min + max) / 2.0;
    let amp = (max - min) / 2.0;
    mid + amp * (std::f64::consts::TAU * (h - peak_hour) / 24.0).cos()
}

/// Light indoors that follows the sun: dark at night, dim at dusk, up to
/// `max` lux when the sun is high.
pub fn sun_lux(max: f64, utc_ms: i64, latitude: f64, longitude: f64) -> f64 {
    let e = homesm_base::sun::elevation(utc_ms, latitude, longitude);
    if e <= -6.0 {
        0.0
    } else if e <= 0.0 {
        max * 0.02 * (e + 6.0) / 6.0
    } else {
        let s = e.to_radians().sin().clamp(0.0, 1.0);
        max * (0.02 + 0.98 * s.powf(0.6))
    }
}

/// Light indoors by what the sun gives through the clouds, in W for each
/// m²: `max` lux at 800, a clear summer's morning.
pub fn weather_lux(max: f64, sun: f64) -> f64 {
    max * (sun.max(0.0) / 800.0).powf(0.8)
}

/// One step of a random walk inside [min, max], reflected at the bounds.
pub fn walk(v: f64, min: f64, max: f64, step: f64, rng: &mut Rng) -> f64 {
    let mut n = v + rng.range(-step, step);
    if n > max {
        n = max - (n - max);
    }
    if n < min {
        n = min + (min - n);
    }
    n.clamp(min, max)
}

/// Rounds to the catalogue's number of decimals.
pub fn round(v: f64, decimals: Option<u32>) -> f64 {
    match decimals {
        Some(d) => {
            let f = 10f64.powi(d.min(6) as i32);
            (v * f).round() / f
        }
        None => v,
    }
}

/// Plain words for a value, for the evidence of an outcome.
pub fn describe(capability: &str, value: &str, data: &Data) -> String {
    match (capability, value, data) {
        ("onoff", "on", Data::Bool(true)) => "on".into(),
        ("onoff", "on", Data::Bool(false)) => "off".into(),
        (_, _, Data::Number(n)) => {
            let cat = homesm_base::catalogue::Catalogue::get();
            let unit = cat
                .capability(capability)
                .and_then(|c| c.value(value))
                .and_then(|d| d.unit.as_deref())
                .and_then(|u| cat.units.unit(u))
                .map(|u| format!(" {}", u.symbol))
                .unwrap_or_default();
            let n = if n.fract() == 0.0 {
                format!("{n:.0}")
            } else {
                format!("{n}")
            };
            format!("{} {n}{unit}", value.replace('_', " "))
        }
        (_, "state", Data::Text(t)) => format!("{} {}", capability.replace('_', " "), t.replace('_', " ")),
        (_, _, Data::Text(t)) => format!("{} {}", value.replace('_', " "), t.replace('_', " ")),
        (_, _, Data::Color(c)) => match c.to_rgb() {
            Some((r, g, b)) => format!("colour #{r:02x}{g:02x}{b:02x}"),
            None => "a colour".into(),
        },
        (_, _, Data::Bool(b)) => format!("{} {}", value.replace('_', " "), if *b { "yes" } else { "no" }),
        (_, _, Data::Null) => format!("no {}", value.replace('_', " ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::time::parse_rfc3339;

    #[test]
    fn the_daily_curve_peaks_in_the_afternoon() {
        // At longitude 0, solar time is UTC.
        let peak = parse_rfc3339("2026-11-07T15:00:00Z").unwrap();
        let low = parse_rfc3339("2026-11-07T03:00:00Z").unwrap();
        assert!((daily(20.0, 23.0, 15.0, peak, 0.0) - 23.0).abs() < 1e-9);
        assert!((daily(20.0, 23.0, 15.0, low, 0.0) - 20.0).abs() < 1e-9);
        // At longitude 15, the solar afternoon comes about an hour earlier in UTC.
        let v = daily(
            20.0,
            23.0,
            15.0,
            parse_rfc3339("2026-11-07T14:00:00Z").unwrap(),
            15.0,
        );
        assert!(v > 22.99, "{v}");
    }

    #[test]
    fn it_is_dark_at_night_and_light_at_noon() {
        let night = parse_rfc3339("2026-11-08T00:00:00Z").unwrap();
        let noon = parse_rfc3339("2026-11-07T12:00:00Z").unwrap();
        assert_eq!(sun_lux(300.0, night, 51.51, -0.13), 0.0);
        let day = sun_lux(300.0, noon, 51.51, -0.13);
        assert!(day > 100.0 && day <= 300.0, "{day}");
    }

    #[test]
    fn a_walk_stays_inside() {
        let mut rng = Rng::new(1);
        let mut v = 50.0;
        for _ in 0..10_000 {
            v = walk(v, 40.0, 60.0, 3.0, &mut rng);
            assert!((40.0..=60.0).contains(&v));
        }
    }

    #[test]
    fn waits_average_out() {
        let mut rng = Rng::new(2);
        let total: f64 = (0..2000).map(|_| rng.wait(4.0).unwrap().as_secs_f64()).sum();
        let mean = total / 2000.0;
        assert!((700.0..1100.0).contains(&mean), "{mean}");
        assert!(rng.wait(0.0).is_none());
    }

    #[test]
    fn evidence_reads_well() {
        assert_eq!(describe("onoff", "on", &Data::Bool(true)), "on");
        assert_eq!(describe("level", "level", &Data::Number(60.0)), "level 60 %");
        assert_eq!(
            describe("color_temperature", "kelvin", &Data::Number(2700.0)),
            "kelvin 2700 K"
        );
        assert_eq!(round(21.456, Some(1)), 21.5);
    }
}
