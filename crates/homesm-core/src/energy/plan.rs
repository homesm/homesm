//! Tonight's plan (docs/contracts/api.md, "Tonight's plan"; architecture.md,
//! "Energy"): `GET /energy/plan`, what the home's rules will run on the
//! devices that use energy in the coming hours, and the best window to start
//! a washing machine, a dishwasher or a dryer that no rule runs then.
//!
//! The runs are the rules engine's coming runs as `GET /automation/next`
//! plans and keeps them (automation/next.rs, [`coming`]), after those that
//! have begun and not ended ([`running`]); the forecasts are
//! read from the model when asked, each hour by its part's `starts`. The
//! price of a coming hour comes from one function ([`coming_prices`]): the
//! home's tariffs, as `GET /energy` prices an hour. Nothing is kept here.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_rules::doc::Pick;
use homesm_rules::{self as rules, NextKind, NextRun};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::forecast::{self, Sun};
use super::{PRICE, PRICE_CURRENCY, has, round, tariffs};
use crate::api::{ApiError, Auth, Principal, R, ok};
use crate::automation::next::{MAX_DEVICES, coming, may_skip, running};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model, Right};

/// The runs one plan gives at most.
pub const MAX_RUNS: usize = 10;
/// The kinds whose devices put a rule's runs in the plan, beside the devices
/// that count energy, measure power or have an estimate.
pub const KINDS: [&str; 8] = [
    "ev_charger",
    "car",
    "washer",
    "dryer",
    "dishwasher",
    "water_heater",
    "heat_pump",
    "air_conditioner",
];
/// The capabilities of a part that counts energy or measures power.
const MEASURES: [&str; 3] = ["energy_meter", "power_measurement", "ev_charger"];
/// The appliances a best time is given for, in the answer's order, each with
/// the hours of its window.
pub const APPLIANCES: [(&str, i64); 3] = [("washer", 2), ("dishwasher", 3), ("dryer", 2)];
/// A sunniest window starts at 08:00 at the earliest and ends by 20:00, in
/// minutes of the home's day.
const SUN_FROM: u32 = 8 * 60;
const SUN_TO: u32 = 20 * 60;
/// The coming prices vary when the dearest window's mean is more than this
/// share of the cheapest's above it.
pub const VARIES: f64 = 0.05;
/// The solar forecast's capability and the value of its hours.
const SOLAR: (&str, &str) = ("solar_forecast", "power");

#[derive(Deserialize)]
struct PlanQuery {
    hours: Option<i64>,
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/energy/plan", get(plan))
}

async fn plan(State(core): State<Arc<Core>>, Auth(p): Auth, Query(q): Query<PlanQuery>) -> R {
    let hours = q.hours.unwrap_or(24);
    if !(1..=rules::NEXT_MAX_HOURS).contains(&hours) {
        return Err(ApiError::invalid("/hours", "1 to 48 hours"));
    }
    ok(answer(&core, &p, hours, now_ms()))
}

/// A forecast by the hour: each hour's start and value, and when its newest
/// reading came.
#[derive(Debug, Default, Clone)]
pub(crate) struct Hourly {
    pub by: BTreeMap<i64, f64>,
    pub newest: Option<i64>,
}

impl Hourly {
    /// Whether it ends more than an hour before `to`: none of its hours is
    /// still to come at `now`, or the last ends before `to` less an hour.
    fn short_of(&self, now: i64, to: i64) -> bool {
        self.by
            .range(now..)
            .next_back()
            .is_none_or(|(start, _)| start + HOUR < to - HOUR)
    }
}

/// The coming prices: by the start of each hour, in a currency.
#[derive(Debug, Default, Clone)]
pub(crate) struct Prices {
    pub hours: Hourly,
    pub currency: Option<String>,
}

/// An instant as a value holds it: RFC 3339 text, or milliseconds.
fn instant(d: &Data) -> Option<i64> {
    match d {
        Data::Text(s) => parse_rfc3339(s),
        Data::Number(n) if n.is_finite() => Some(*n as i64),
        _ => None,
    }
}

/// The hours a device publishes ahead for a capability's value: of each of
/// its parts `hour_1`, `hour_2`, …, its `starts` and the value, when both
/// are known.
fn hours_ahead(m: &Model, d: &DeviceRec, capability: &str, value: &str) -> Hourly {
    let mut out = Hourly::default();
    for part in d.info.parts.iter().filter(|x| x.part.starts_with("hour_")) {
        if !has(d, &part.part, capability) {
            continue;
        }
        let read = |v: &str| {
            m.values
                .get(&(
                    d.id.clone(),
                    part.part.clone(),
                    capability.to_owned(),
                    v.to_owned(),
                ))
                .filter(|x| !matches!(x.quality, Quality::Unknown | Quality::Unavailable))
        };
        let (Some(s), Some(x)) = (read("starts"), read(value)) else {
            continue;
        };
        let (Some(start), Some(n)) = (instant(&s.data), x.data.as_f64().filter(|n| n.is_finite())) else {
            continue;
        };
        out.by.entry(start).or_insert(n);
        out.newest = out.newest.max(Some(s.at.max(x.at)));
    }
    out
}

/// The prices of the coming hours from `now` to `to`, by the start of each
/// whole hour, with their currency: the one place the plan learns what a
/// coming hour costs. The home's electricity tariff in force in each hour
/// prices it as `GET /energy` prices an hour (`tariffs::Pricing::at`): a
/// fixed price, a time-of-use table, or the hourly price the device a
/// device tariff names published for the hour (its parts `hour_1`, … with
/// their `starts`), through the tariff's formula. An hour a device tariff
/// would price at its fallback, the device having published nothing for it
/// yet (or being in another currency), is not known; nor is one before the
/// first tariff. None without tariffs. Takes the model's lock, and none
/// while it reads the public holidays.
pub(crate) fn coming_prices(core: &Core, home: &str, now: i64, to: i64) -> Prices {
    let mut hours: Vec<i64> = Vec::new();
    let mut h = now.div_euclid(HOUR) * HOUR;
    while h < to {
        hours.push(h);
        h += HOUR;
    }
    let (mut pricing, tz, newest) = {
        let m = lock(&core.model);
        let tz = m.tz_of(home).clone();
        let Some((t, _)) = m.tariffs.of(home) else {
            return Prices::default();
        };
        let Some(mut pr) = tariffs::Pricing::new(&t, tz.clone()) else {
            return Prices::default();
        };
        let mut newest = None;
        for id in pr.devices_named(&pr.local_days(&hours)) {
            let used = m
                .devices
                .get(&id)
                .filter(|d| d.home == home && currency_of(&m, d).eq_ignore_ascii_case(&pr.currency));
            let ahead = used.map(|d| hours_ahead(&m, d, PRICE.0, PRICE.2));
            newest = newest.max(ahead.as_ref().and_then(|a| a.newest));
            pr.set_device(
                id,
                ahead.map(|a| super::Hourly {
                    by: a.by,
                    carried: None,
                }),
            );
        }
        (pr, tz, newest)
    };
    let local = pricing.local_days(&hours);
    if pricing.needs_holidays(&local)
        && let (Some(a), Some(b)) = (local.iter().min().copied(), local.iter().max().copied())
    {
        pricing.set_holidays(tariffs::holidays_of(core, home, &tz.name, a - 1, b + 1));
    }
    Prices {
        hours: Hourly {
            by: hours
                .into_iter()
                .filter_map(|h| match pricing.at(h) {
                    Some((p, false)) if p.is_finite() => Some((h, p)),
                    _ => None,
                })
                .collect(),
            newest,
        },
        currency: Some(pricing.currency.clone()),
    }
}

/// A price device's currency: its part `now`'s, EUR when it says none.
fn currency_of(m: &Model, d: &DeviceRec) -> String {
    m.values
        .get(&(d.id.clone(), PRICE.1.into(), PRICE.0.into(), "currency".into()))
        .and_then(|v| match &v.data {
            Data::Text(c) if !c.is_empty() => Some(c.to_ascii_uppercase()),
            _ => None,
        })
        .unwrap_or_else(|| PRICE_CURRENCY.to_owned())
}

/// The home's solar forecasts that `p` may read, added up, hour by hour:
/// an hour every one of them gives. By the sun's rule, as `GET /energy`
/// gives its forecast (Decision 25, forecast.rs): in a home with a solar
/// part every one of them for whoever may see a grid part (with none, a
/// solar part) and none for anyone else; in a home with none, those `p`
/// may see. None when there is none to read.
fn solar(m: &Model, p: &Principal, sun: &Sun) -> Option<Hourly> {
    let whole = match sun.whole_for(m, p) {
        Some(false) => return None,
        Some(true) => true,
        None => false,
    };
    let mut all = m.devices.values().filter(|d| {
        d.home == p.home
            && (whole || forecast::sees(m, p, &d.id))
            && d.info
                .parts
                .iter()
                .any(|x| x.part.starts_with("hour_") && has(d, &x.part, SOLAR.0))
    });
    let first = all.next()?;
    let mut out = hours_ahead(m, first, SOLAR.0, SOLAR.1);
    for d in all {
        let more = hours_ahead(m, d, SOLAR.0, SOLAR.1);
        out.by.retain(|start, _| more.by.contains_key(start));
        for (start, w) in &mut out.by {
            *w += more.by.get(start).copied().unwrap_or(0.0);
        }
        out.newest = out.newest.max(more.newest);
    }
    Some(out)
}

/// Whether a device puts a rule's runs in the plan: a part of it counts
/// energy, measures power or has an estimate, or it or a part of it is of
/// one of [`KINDS`].
fn counts(d: &DeviceRec) -> bool {
    KINDS.contains(&d.kind.as_str())
        || d.parts.values().any(|o| o.estimate.is_some())
        || d.info.parts.iter().any(|x| {
            KINDS.contains(&d.part_kind(&x.part).as_str())
                || x.capabilities
                    .iter()
                    .any(|c| MEASURES.contains(&c.capability.as_str()))
        })
}

/// Whether a device is of a kind: its own, or a part's.
fn of_kind(d: &DeviceRec, kind: &str) -> bool {
    d.kind == kind || d.info.parts.iter().any(|x| d.part_kind(&x.part) == kind)
}

/// Why a run comes then, in the plan's words.
fn why(r: &NextRun) -> &'static str {
    match r.kind {
        NextKind::Time => "time",
        NextKind::Sun => "sun",
        NextKind::Calendar => "calendar",
        NextKind::BestHours => match &r.best {
            Some(b) if b.pick == Pick::Lowest && b.capability == PRICE.0 => "cheapest",
            Some(b) if b.pick == Pick::Highest && b.capability == SOLAR.0 => "sunniest",
            _ => "best",
        },
    }
}

/// The windows of `len` forecast hours one after another, all known, that
/// start at `now` or later and end by `to` and for which `fits(start, end)`
/// holds: each one's start and mean, the earliest first.
fn windows(
    by: &BTreeMap<i64, f64>,
    len: i64,
    now: i64,
    to: i64,
    fits: impl Fn(i64, i64) -> bool,
) -> Vec<(i64, f64)> {
    by.range(now..)
        .filter_map(|(start, _)| {
            let end = start + len * HOUR;
            if end > to || !fits(*start, end) {
                return None;
            }
            let mut sum = 0.0;
            for k in 0..len {
                sum += by.get(&(start + k * HOUR))?;
            }
            Some((*start, sum / len as f64))
        })
        .collect()
}

/// A window between 08:00 and 20:00 of one day of the home's.
fn in_daylight(tz: &TimeZone, start: i64, end: i64) -> bool {
    let minutes = |t: i64| {
        let c = tz.civil(t);
        c.hour * 60 + c.minute
    };
    tz.local_day(start) == tz.local_day(end) && minutes(start) >= SUN_FROM && minutes(end) <= SUN_TO
}

/// The best window of `len` hours to start an appliance: the sunniest by
/// the solar forecast, else the cheapest where the coming prices vary; with
/// its reason and mean.
pub(crate) enum Best {
    Sunniest { from: i64, watts: f64 },
    Cheapest { from: i64, price: f64 },
}

pub(crate) fn best_window(
    tz: &TimeZone,
    sun: Option<&Hourly>,
    prices: &Hourly,
    len: i64,
    now: i64,
    to: i64,
) -> Option<Best> {
    if let Some(sun) = sun {
        // The first of the sunniest, so a tie goes to the earlier.
        let best = windows(&sun.by, len, now, to, |s, e| in_daylight(tz, s, e))
            .into_iter()
            .fold(None::<(i64, f64)>, |b, w| match b {
                Some(b) if b.1 >= w.1 => Some(b),
                _ => Some(w),
            });
        if let Some((from, watts)) = best.filter(|(_, w)| *w > 0.0) {
            return Some(Best::Sunniest { from, watts });
        }
    }
    let all = windows(&prices.by, len, now, to, |_, _| true);
    let cheapest = all.iter().copied().fold(None::<(i64, f64)>, |b, w| match b {
        Some(b) if b.1 <= w.1 => Some(b),
        _ => Some(w),
    })?;
    let dearest = all.iter().map(|(_, x)| *x).fold(f64::NEG_INFINITY, f64::max);
    (dearest - cheapest.1 > VARIES * cheapest.1.abs()).then_some(Best::Cheapest {
        from: cheapest.0,
        price: cheapest.1,
    })
}

/// `GET /energy/plan`'s answer for `p` at `now`, for `hours` (1 to 48).
pub(crate) fn answer(core: &Arc<Core>, p: &Principal, hours: i64, now: i64) -> Json {
    let to = now + hours * HOUR;
    // Before the plan's locks: they read the model and the public holidays.
    let prices = coming_prices(core, &p.home, now, to);
    let sun_rule = Sun::of(core, &p.home);
    let mut a = lock(&core.auto);
    let m = lock(&core.model);
    let (runs, more) = coming(core, &mut a, &m, p, hours, now);
    // A run that has begun and not ended first: it is not among the coming.
    let begun = running(core, &a, &m, p, now);
    drop(a);
    let sees = |d: &str| p.device_right(&m, d) >= Right::See;
    let counted = |d: &String| m.devices.get(d).is_some_and(counts);
    let lines: Vec<(&NextRun, bool)> = begun
        .iter()
        .map(|r| (r, true))
        .chain(runs.iter().map(|r| (r, false)))
        .filter(|(r, _)| r.devices.iter().any(counted))
        .collect();
    // A device a run of the window commands has no best time of its own.
    let commanded: BTreeSet<&str> = lines
        .iter()
        .flat_map(|(r, _)| r.devices.iter().map(String::as_str))
        .collect();
    let may = may_skip(p);
    let more = more || lines.len() > MAX_RUNS;
    let runs_json: Vec<Json> = lines
        .iter()
        .take(MAX_RUNS)
        .map(|(r, began)| {
            let devices: Vec<&String> = r
                .devices
                .iter()
                .filter(|d| counted(d) && sees(d))
                .take(MAX_DEVICES)
                .collect();
            let mut j = json!({
                "rule": r.rule,
                "name": r.name,
                "at": format_rfc3339(r.at),
                "devices": devices,
                "why": why(r),
                "running": began,
                "skipped": r.skipped,
                // A run that has begun can no longer be left out.
                "may_skip": may && !began,
            });
            if let Some(u) = r.until {
                j["until"] = json!(format_rfc3339(u));
            }
            j
        })
        .collect();

    let tz = m.tz_of(&p.home).clone();
    let sun = solar(&m, p, &sun_rule);
    let mut best = Vec::new();
    for (kind, len) in APPLIANCES {
        let devices: Vec<&String> = m
            .devices
            .values()
            .filter(|d| {
                d.home == p.home
                    && !matches!(
                        d.module.as_str(),
                        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE
                    )
                    && of_kind(d, kind)
                    && !commanded.contains(d.id.as_str())
                    && sees(&d.id)
            })
            .map(|d| &d.id)
            .take(MAX_DEVICES)
            .collect();
        if devices.is_empty() {
            continue;
        }
        let Some(w) = best_window(&tz, sun.as_ref(), &prices.hours, len, now, to) else {
            continue;
        };
        let line = |from: i64, why: &str| {
            json!({
                "kind": kind,
                "devices": devices,
                "from": format_rfc3339(from),
                "to": format_rfc3339(from + len * HOUR),
                "why": why,
            })
        };
        best.push(match w {
            Best::Sunniest { from, watts } => {
                let mut j = line(from, "sunniest");
                j["mean_solar_w"] = json!(round(watts, 0));
                j
            }
            Best::Cheapest { from, price } => {
                let mut j = line(from, "cheapest");
                j["mean_price"] = json!(round(price, 4));
                j["currency"] = json!(prices.currency.as_deref().unwrap_or(PRICE_CURRENCY));
                j
            }
        });
    }

    let mut missing = Vec::new();
    if prices.hours.short_of(now, to) {
        missing.push("price");
    }
    if sun.as_ref().is_some_and(|s| s.short_of(now, to)) {
        missing.push("solar_forecast");
    }
    let as_of = prices.hours.newest.max(sun.as_ref().and_then(|s| s.newest));
    json!({
        "from": format_rfc3339(now),
        "to": format_rfc3339(to),
        "as_of": as_of.map(format_rfc3339),
        "runs": runs_json,
        "more": more,
        "best": best,
        "missing": missing,
    })
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
