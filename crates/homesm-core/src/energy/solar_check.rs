//! Solar against the forecast (docs/contracts/api.md, "Energy", Solar
//! against the forecast): what the home's solar parts produced in the last
//! [`WINDOW`] ÷ what its solar forecast devices gave for those hours, the
//! value `solar_vs_forecast` of the home's Energy device and what its alert
//! "solar below forecast" reads. Each forecast device gives each hour's
//! power by its hourly part for that hour (the last power `hour_1` gave
//! before the hour began), and any time no hourly part covers by its `now`
//! part's power through it; the devices added. Given once those hours'
//! forecast is at least [`MIN_FORECAST_WH`]. (energy/forecast.rs is the
//! morning forecast of the day, a thing of its own.)

use std::sync::Arc;

use homesm_base::time::{HOUR, MINUTE};

use super::Setup;
use super::roles::{self, Role};
use crate::core::{Core, lock};
use crate::history;
use crate::model::Model;

/// The time read back from now.
pub const WINDOW: i64 = 2 * HOUR;
/// The forecast's energy over the window it is given with at least, Wh.
pub const MIN_FORECAST_WH: f64 = 500.0;
/// The forecast devices of a home read at most.
pub const MAX_DEVICES: usize = 16;
const FIVE: i64 = 5 * MINUTE;

/// What a forecast device gave for `(a, b)`, in Wh: each hour by the last
/// power its hourly part gave for it (`hourly`, `(hour start, W)`), else by
/// its `now` part's power through the time (`now_power`, readings oldest
/// first, each holding until the next).
pub fn forecast_wh(hourly: &[(i64, f64)], now_power: &[(i64, Option<f64>)], (a, b): (i64, i64)) -> f64 {
    let mut wh = 0.0;
    let mut hour = roles::hour_of(a);
    while hour < b {
        let (x, y) = (hour.max(a), (hour + HOUR).min(b));
        if y > x {
            match hourly.iter().find(|(h, _)| *h == hour) {
                Some((_, w)) => wh += w * (y - x) as f64 / HOUR as f64,
                None => wh += through(now_power, (x, y)),
            }
        }
        hour += HOUR;
    }
    wh
}

/// The energy of power readings over `(x, y)`, each holding until the next.
fn through(readings: &[(i64, Option<f64>)], (x, y): (i64, i64)) -> f64 {
    let mut wh = 0.0;
    for (i, (t, w)) in readings.iter().enumerate() {
        let next = readings.get(i + 1).map_or(y, |n| n.0);
        let (s, z) = ((*t).max(x), next.min(y));
        if let (Some(w), true) = (w, z > s) {
            wh += w * (z - s) as f64 / HOUR as f64;
        }
    }
    wh
}

/// A solar part and its parent, as `(device, part)`.
pub type Part = ((String, String), Option<(String, String)>);

/// The places of the parts at the top of the solar role: those whose
/// parent is no solar part of them.
pub fn top_level(parts: &[Part]) -> Vec<usize> {
    (0..parts.len())
        .filter(|&i| {
            parts[i]
                .1
                .as_ref()
                .is_none_or(|up| !parts.iter().any(|(x, _)| x == up))
        })
        .collect()
}

/// Produced ÷ forecast, once the forecast is at least [`MIN_FORECAST_WH`].
pub fn ratio(produced_wh: f64, forecast: f64) -> Option<f64> {
    (forecast >= MIN_FORECAST_WH).then(|| (produced_wh / forecast).max(0.0))
}

/// Each solar forecast device of `home`: its `now` part's and its `hour_1`
/// part's power values.
fn forecasts(m: &Model, home: &str) -> Vec<(Option<i64>, Option<i64>)> {
    let mut ids: Vec<&String> = m
        .devices
        .values()
        .filter(|d| d.home == home)
        .filter(|d| {
            d.info
                .parts
                .iter()
                .any(|p| p.capabilities.iter().any(|c| c.capability == "solar_forecast"))
        })
        .map(|d| &d.id)
        .collect();
    ids.sort();
    ids.into_iter()
        .take(MAX_DEVICES)
        .map(|d| {
            let id = |part: &str| {
                m.value_ids
                    .get(&(
                        d.clone(),
                        part.to_owned(),
                        "solar_forecast".to_owned(),
                        "power".to_owned(),
                    ))
                    .copied()
            };
            (id("now"), id("hour_1"))
        })
        .collect()
}

/// `solar_vs_forecast` of `home` at `now`, on the database thread: none
/// without a solar part or a forecast, or below [`MIN_FORECAST_WH`].
pub(crate) fn solar_vs_forecast_on(
    core: &Core,
    dbs: &crate::db::Dbs,
    home: &str,
    now: i64,
) -> Result<Option<f64>, String> {
    let (solar, devices) = {
        let m = lock(&core.model);
        let s = Setup::home(&m, home);
        // The solar role's top-level parts, each within its span.
        let counted: Vec<&super::Counted> = s.counted().iter().filter(|c| c.role == Role::Solar).collect();
        let tree: Vec<Part> = counted
            .iter()
            .map(|c| {
                (
                    (c.device.clone(), c.part.clone()),
                    c.parent.as_ref().map(|p| (p.device.clone(), p.part.clone())),
                )
            })
            .collect();
        let solar: Vec<(i64, Option<i64>, Option<i64>)> = top_level(&tree)
            .into_iter()
            .filter_map(|i| counted.get(i))
            .filter_map(|c| Some((c.out?, c.from_hour, c.until_hour)))
            .collect();
        (solar, forecasts(&m, home))
    };
    if solar.is_empty() || devices.is_empty() {
        return Ok(None);
    }
    let (a, b) = (now - WINDOW, now);
    let shared = &core.history;
    let limit = history::MAX_POINTS;
    let mut forecast = 0.0;
    for (now_part, hour_1) in devices {
        // The last power `hour_1` gave before each hour began: for the hour
        // after the one it was given in.
        let mut hourly: Vec<(i64, f64)> = Vec::new();
        if let Some(v) = hour_1 {
            for (t, w) in
                history::read_raw_numbers(dbs, shared, v, (roles::hour_of(a) - HOUR, b), limit, None)?
            {
                let Some(w) = w else { continue };
                let hour = roles::hour_of(t) + HOUR;
                match hourly.last_mut() {
                    Some(l) if l.0 == hour => l.1 = w,
                    _ => hourly.push((hour, w)),
                }
            }
        }
        let now_power = match now_part {
            Some(v) => history::read_raw_numbers(dbs, shared, v, (a, b), limit, None)?,
            None => Vec::new(),
        };
        forecast += forecast_wh(&hourly, &now_power, (a, b));
    }
    // What the solar parts produced: their 5-minute rows, each cut to the
    // window.
    let mut produced = 0.0;
    for (v, since, until) in solar {
        let (a, b) = (since.map_or(a, |x| x.max(a)), until.map_or(b, |x| x.min(b)));
        if b <= a {
            continue;
        }
        let cut = |start: i64, x: f64| {
            let overlap = (start + FIVE).min(b) - start.max(a);
            if overlap <= 0 {
                0.0
            } else {
                x * overlap as f64 / FIVE as f64
            }
        };
        let rows = history::read_stats(dbs, v, a - FIVE, b, false, limit)?.rows;
        let mut seen: Vec<i64> = Vec::new();
        for r in &rows {
            produced += cut(r.start, r.sum.unwrap_or(0.0));
            seen.push(r.start);
        }
        let u = lock(shared).unwritten(v, false);
        for r in u.ended.iter().chain(u.running.as_ref()) {
            if !seen.contains(&r.start) {
                produced += cut(r.start, r.sum.unwrap_or(0.0));
            }
        }
    }
    Ok(ratio(produced, forecast))
}

/// Whether a home has what `solar_vs_forecast` reads: a solar part and a
/// solar forecast device (what the alert "solar below forecast" is listed
/// by).
pub(crate) fn of_home(m: &Model, home: &str) -> bool {
    !forecasts(m, home).is_empty()
        && Setup::home(m, home)
            .counted()
            .iter()
            .any(|c| c.role == Role::Solar)
}

/// [`solar_vs_forecast_on`] from the async side: the value the Energy
/// device gives and its alert reads.
pub(crate) async fn solar_vs_forecast(core: &Arc<Core>, home: &str, now: i64) -> Option<f64> {
    let (c, h) = (core.clone(), home.to_owned());
    match core
        .db
        .call(move |dbs| solar_vs_forecast_on(&c, dbs, &h, now))
        .await
    {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("energy: solar against the forecast was not worked out: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At 14:40, a forecast of 1.8, 1.5 and 1.2 kW for the hours from
    /// 12:00, 13:00 and 14:00 gives 2.9 kWh from 12:40, and 1.16 kWh
    /// produced is 0.4; a dark morning's 0.4 kWh gives none.
    #[test]
    fn solar_against_the_forecast_over_the_last_two_hours() {
        let h = |x: i64| x * HOUR;
        let now = h(14) + 40 * MINUTE;
        let hourly = [(h(12), 1800.0), (h(13), 1500.0), (h(14), 1200.0)];
        let f = forecast_wh(&hourly, &[], (now - WINDOW, now));
        assert!((f - 2900.0).abs() < 1e-6, "{f}");
        assert!((ratio(1160.0, f).unwrap() - 0.4).abs() < 1e-9);
        assert_eq!(ratio(100.0, 400.0), None);
        // An hour no hourly part covers, by the `now` part's power.
        let now_power = [(h(12), Some(600.0)), (h(14), Some(1200.0))];
        let f = forecast_wh(&hourly[..1], &now_power, (now - WINDOW, now));
        assert!(
            (f - (1800.0 / 3.0 + 600.0 + 1200.0 * 2.0 / 3.0)).abs() < 1e-6,
            "{f}"
        );
    }
}
