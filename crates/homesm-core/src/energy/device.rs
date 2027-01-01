//! The home's Energy device (docs/contracts/capabilities.md, "The home's
//! Energy device"; docs/contracts/api.md, "The Energy device and ready-made
//! alerts"): one device of a module named `energy` that has no process, made
//! by the core for every home, at start and when a home is added (its
//! module device is the home's id), in the whole home and in no room. Its
//! one part has `home_energy`, the home's figures as a whole, for rules,
//! tiles and history. It is never counted in energy (energy.rs,
//! always_on.rs and constant.rs leave the module out).
//!
//! One task keeps every home's. Every minute it works out today so far from
//! `GET /energy`'s own answer for the home as a whole ([`use_of`] with a
//! principal who sees every device, [`as_home`]); at start, at each local
//! midnight and when what the days rest on changes ([`basis`]), the month's
//! closed days once, kept in memory, and always on (`GET
//! /energy/always-on`'s). Then the ready-made alerts (alerts.rs) look at
//! the figures. A value is written when it moved by at least [`MOVE`] (or
//! crossed zero, or came from or went to unknown; a count, a boolean or a
//! text on any change), at most every [`GAP`] ([`Gate`]).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use homesm_base::time::{HOUR, MINUTE, SECOND, format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_protocol as proto;
use serde_json::Value as Json;

use super::{EnergyQuery, use_of};
use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model, Right, Rights};

pub const MODULE: &str = "energy";
pub const PART: &str = "main";
pub const CAP: &str = "home_energy";
/// A value is written at most this often.
pub const GAP: i64 = 10 * SECOND;
/// A number is written when it moved by at least this share of what was
/// written last.
pub const MOVE: f64 = 0.05;
/// A meter of the whole home not heard from this long is silent.
pub const SILENT: i64 = 60 * MINUTE;
/// The values that are counts: written on any change.
const COUNTS: [&str; 3] = ["meters_silent", "active_alerts", "water_continuous_minutes"];
/// The values a home has only where it has the thing they read: never
/// written while unknown and never written before, so a home without them
/// has none ([`Gate::pass`]).
pub const OPTIONAL: [&str; 7] = [
    "capacity_peak",
    "capacity_projected",
    "capacity_threshold",
    "phase_load",
    "solar_vs_forecast",
    "budget_left",
    "budget_projected",
];

/// The device's name, in the installation's language.
fn name(lang: &str) -> &'static str {
    homesm_words::text(lang, homesm_words::key!("energy.device"))
}

fn device_info(home: &str, name: &str) -> proto::Device {
    proto::Device::new(
        home.to_owned(),
        vec![proto::Identifier::new("vendor", format!("energy:{home}"))],
        proto::Availability::Online,
        vec![proto::Part::new(PART, vec![proto::PartCapability::new(CAP)])],
    )
    .maker("homesm")
    .model("Energy")
    .kind("home_energy")
    .service(true)
    .suggested_name(name.to_owned())
}

/// The home's Energy device, once the core has made it.
pub fn of_home(m: &Model, home: &str) -> Option<String> {
    m.device_id_for(MODULE, home).cloned()
}

/// Makes the Energy device of every home with energy on that has none, in
/// the whole home: how many it made. A home with energy off has none made
/// (energy/switch.rs).
pub fn ensure(core: &Arc<Core>) -> usize {
    let missing: Vec<String> = {
        let m = lock(&core.model);
        m.homes()
            .into_iter()
            .filter(|h| m.energy.on(&h.id) && m.device_id_for(MODULE, &h.id).is_none())
            .map(|h| h.id.clone())
            .collect()
    };
    if missing.is_empty() {
        return 0;
    }
    let lang = lock(&core.model).home_language();
    for home in &missing {
        lock(&core.adding).hint(MODULE, home, home);
        core.module_devices(MODULE, vec![device_info(home, name(&lang))], false);
    }
    missing.len()
}

/// A principal who sees the home as a whole: every device of it, as an
/// administrator does (Decision 25: the household's total is everyone's
/// business), for the figures of the Energy device.
pub(crate) fn as_home(m: &Model, home: &str) -> Principal {
    Principal {
        person: String::new(),
        rights: Rights::administrator(),
        read_all: true,
        token: String::new(),
        kind: "core".into(),
        home: home.to_owned(),
        installation: Right::None,
        building: m.building.on,
    }
}

/// A person of the home as a principal, with their rights there; none for
/// one who has none (a building gives them nothing there).
pub(crate) fn as_person(m: &Model, home: &str, person: &str) -> Option<Principal> {
    let x = m.people.get(person)?;
    let rights = crate::building::rights_in(m, x, home)?;
    Some(Principal {
        person: person.to_owned(),
        read_all: rights.is_admin(),
        rights,
        token: String::new(),
        kind: "core".into(),
        home: home.to_owned(),
        installation: m.building.installation(person),
        building: m.building.on,
    })
}

/// The home's meters of the whole home: its grid and home parts by their
/// effective roles, the parts always on's meter of the home is chosen from
/// (always_on.rs, `HomeParts`), one rule for both.
pub(crate) fn home_meters(m: &Model, home: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = super::always_on::HomeParts::of(m, home)
        .whole()
        .map(|x| (x.device.id.clone(), x.part.to_owned()))
        .collect();
    out.sort();
    out
}

/// The right `rights` give on a home's Energy device, `r` as the home and
/// its place give it (model.rs, `right_of`). Its values are the home's as a
/// whole (Decision 25), so the device is seen by an administrator, by
/// someone who may see the home's grid or home part, and in a home with
/// neither by someone who may see every part its figures count.
pub(crate) fn right_on(m: &Model, person: Option<&str>, rights: &Rights, d: &DeviceRec, r: Right) -> Right {
    if rights.is_admin() || r < Right::See {
        return r;
    }
    let sees = |id: &str| m.right_of(person, rights, id) >= Right::See;
    // As `GET /energy` gives the home's figures: to someone who may see a
    // grid part, in a home with none a home part.
    let parts = super::always_on::HomeParts::of(m, &d.home);
    let ok = if !parts.grid.is_empty() {
        parts.grid.iter().any(|x| sees(&x.device.id))
    } else if !parts.home.is_empty() {
        parts.home.iter().any(|x| sees(&x.device.id))
    } else {
        super::gather(m, &as_home(m, &d.home), None)
            .counted
            .iter()
            .all(|c| sees(&c.device))
    };
    if ok { r } else { Right::None }
}

/// A home's Energy device stays in its home and in no room (`PATCH
/// /devices/{id}`): `home` and `place` other than its own are refused.
pub(crate) fn stays(m: &Model, id: &str, home: Option<&str>, place: Option<&str>) -> Result<(), ApiError> {
    let Some(d) = m.devices.get(id).filter(|d| d.module == MODULE) else {
        return Ok(());
    };
    if home.is_some_and(|h| h != d.home) {
        return Err(ApiError::invalid(
            "/home",
            "the home's Energy device stays in its home",
        ));
    }
    if place.is_some_and(|x| x != d.home) {
        return Err(ApiError::invalid(
            "/place",
            "the home's Energy device is in no room",
        ));
    }
    Ok(())
}

/// The meters of the whole home that count as not heard now: each with the
/// moment it began to (an hour after it was last heard), or none when it
/// is unavailable and that is not known.
pub(crate) fn silent_meters(m: &Model, home: &str, now: i64) -> Vec<((String, String), Option<i64>)> {
    let mut out = Vec::new();
    for (device, part) in home_meters(m, home) {
        let Some(d) = m.devices.get(&device) else { continue };
        let value = |cap: &str, v: &str| {
            m.values
                .get(&(device.clone(), part.clone(), cap.to_owned(), v.to_owned()))
        };
        let energy = value("energy_meter", "imported");
        let unavailable = d.info.availability != proto::Availability::Online
            || energy.is_some_and(|s| s.quality == Quality::Unavailable);
        let heard = [energy, value("power_measurement", "power")]
            .into_iter()
            .flatten()
            .map(|s| s.at)
            .max();
        let late = heard.is_none_or(|h| now - h >= SILENT);
        if unavailable || late {
            let since = heard.filter(|_| !unavailable).map(|h| h + SILENT);
            out.push(((device, part), since));
        }
    }
    out
}

/// What the home's closed days rest on, as a number that changes with it:
/// its devices, their places and estimates, their parts' energy settings
/// and kinds, and the price. Which stored days are to be redone the day
/// rollup says itself (days.rs, `redo_from`).
pub(crate) fn basis(m: &Model, home: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut devices: Vec<&DeviceRec> = m.devices.values().filter(|d| d.home == home).collect();
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    for d in devices {
        d.id.hash(&mut h);
        d.module.hash(&mut h);
        d.place.hash(&mut h);
        for (part, o) in &d.parts {
            part.hash(&mut h);
            // Its energy settings and kind: its role, parent and the rest.
            format!("{:?}", o.energy).hash(&mut h);
            o.kind.hash(&mut h);
            if let Some(e) = &o.estimate {
                e.watts.to_bits().hash(&mut h);
                e.off_watts.map(f64::to_bits).hash(&mut h);
                e.constant.hash(&mut h);
            }
        }
        d.helper.as_ref().map(|x| x.to_string()).hash(&mut h);
    }
    // The tariffs the home's days are priced by (its own or the default).
    m.tariffs.of(home).map(|(t, _)| format!("{t:?}")).hash(&mut h);
    h.finish()
}

// ------------------------------------------------------------------ the figures

/// The home's figures this minute, for its values and its alerts.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Figures {
    pub energy_today: Option<f64>,
    pub cost_today: Option<f64>,
    pub energy_month: Option<f64>,
    pub cost_month: Option<f64>,
    pub currency: Option<String>,
    /// Today so far against usual by now, in percent: by the cost with a
    /// price, else by the energy, by the energy alone with solar panels or a
    /// battery; none while the usual is not known or is 0.
    pub above_usual: Option<f64>,
    /// Today's usual by now, in Wh: far above usual needs 1 kWh of it.
    pub usual_wh: Option<f64>,
    /// Whether it is 10:00 local or later, from when far above usual is
    /// checked.
    pub from_ten: bool,
    pub always_on: Option<f64>,
    pub always_on_estimated: Option<bool>,
    /// The meters of the whole home not heard, each with since when.
    pub silent: Vec<((String, String), Option<i64>)>,
    pub price_now: Option<f64>,
    /// Water running (the live topic's, energy/live.rs): its whole minutes
    /// and since when while it runs (0 and none while it does not); none in a
    /// home with no water part.
    pub water: Option<(i64, Option<i64>)>,
    /// The capacity fee now (capacity.rs, `now_of`); none in a home with no
    /// capacity fee.
    pub capacity: Option<CapacityNow>,
    /// Each phase's load in percent of the main fuse (the live topic's
    /// `phases[].load`), by phase number; empty with no main fuse or no
    /// phase currents.
    pub phases: Vec<(u8, f64)>,
    /// Solar against its forecast as a share (solar_check.rs,
    /// `solar_vs_forecast_on`); none while it gives none.
    pub solar_vs_forecast: Option<f64>,
    /// The budget left and the period's projected cost (budget.rs, the
    /// budget's `left` and `projected`); none while the home has no budget.
    pub budget: Option<(Option<f64>, Option<f64>)>,
}

/// The capacity fee's figures now, as capacity.rs gives them for the
/// running month.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CapacityNow {
    /// The kW billed so far (`capacity.kw`).
    pub peak_kw: f64,
    /// The hour (or quarter hour) running: its start and end, its
    /// projection and what it must stay under (`projected`,
    /// `threshold_kw`).
    pub running: Option<(i64, i64, f64, f64)>,
}

impl CapacityNow {
    pub(crate) fn of(m: &super::capacity::Month) -> CapacityNow {
        CapacityNow {
            peak_kw: m.billed_kw,
            running: m.now.map(|n| (n.start, n.end, n.kw, n.threshold_kw)),
        }
    }
}

/// What an answer of `GET /energy` gives: its energy, measured and
/// estimated together, the energy's cost and the currency.
pub(crate) fn totals(v: &Json) -> (f64, Option<f64>, Option<String>) {
    let wh = v["measured_wh"].as_f64().unwrap_or(0.0) + v["estimated_wh"].as_f64().unwrap_or(0.0);
    let cost = v["energy_cost"].as_f64();
    let currency = v["currency"].as_str().map(str::to_owned);
    (wh, cost, currency)
}

fn period(from: i64, to: i64) -> EnergyQuery {
    EnergyQuery {
        from: Some(format_rfc3339(from)),
        to: Some(format_rfc3339(to)),
        ..Default::default()
    }
}

/// What a home's figures keep from minute to minute.
#[derive(Default)]
pub(crate) struct Kept {
    /// The local day the month's closed days and always on are of.
    day: Option<i64>,
    basis: u64,
    /// The month's closed days: their energy and its cost.
    month: Option<(f64, Option<f64>)>,
    always_on: Option<(Option<f64>, bool)>,
    /// When each meter that is unavailable was first seen so.
    unavailable: HashMap<(String, String), i64>,
    /// Above usual: when it was last worked out, its percent and the usual
    /// by then; and the usual's days' figures, kept for the day.
    usual_at: Option<i64>,
    usual: (Option<f64>, Option<f64>),
    usual_kept: super::usual::Kept,
    /// The budget: when it was last worked out, and what it gave.
    budget_at: Option<i64>,
    budget: Option<(Option<f64>, Option<f64>)>,
    /// The budget was set or taken away since it was read: read again at
    /// its next step, as with one set.
    budget_pending: bool,
    pub(crate) gate: Gate,
    /// When the figures were last worked out, and when they are next
    /// ([`Due`]).
    worked: Option<i64>,
    due: Due,
    /// An input changed since the figures were worked out: a reading of
    /// what they read, a device, a place, a tariff, an alert's settings.
    pub(crate) touched: bool,
}

/// When a home's figures are worked out next, besides when an input
/// changes: every minute while they move by time alone ([`by_time`]), else
/// at the first boundary that changes them ([`boundary`]), else not until
/// an input changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Due {
    pub(crate) every_minute: bool,
    pub(crate) at: Option<i64>,
}

/// Above usual is worked out this often.
pub const USUAL_EVERY: i64 = 5 * MINUTE;
/// The budget left and its projection are worked out this often: each reads
/// the period and the last closed days through `GET /energy`.
pub const BUDGET_EVERY: i64 = 5 * MINUTE;

/// Whether the home has power of its own, from solar panels or a battery:
/// what it pays then follows the sun as much as what it uses.
fn own_power(m: &Model, home: &str) -> bool {
    use super::roles::Role;
    super::Setup::home(m, home)
        .counted()
        .iter()
        .any(|c| matches!(c.role, Role::Solar | Role::Battery))
}

/// Today against its usual as a percent of it: none when the usual is 0 or
/// below.
fn above(today: f64, usual: f64) -> Option<f64> {
    (usual > 0.0).then(|| (today - usual) / usual * 100.0)
}

/// Every home's: what its figures keep and its alerts (alerts.rs).
#[derive(Default)]
pub struct State {
    pub(crate) homes: std::sync::Mutex<HashMap<String, Kept>>,
    pub(crate) alerts: super::alerts::Alerts,
    /// Wakes the task: an alert was turned on or changed, a home's inputs
    /// changed, a home's switch moved.
    pub wake: tokio::sync::Notify,
    /// Whether the task runs: only while a home has energy on.
    running: std::sync::atomic::AtomicBool,
    /// The homes touched are worked out at once, not at the next minute: an
    /// alert's settings, a home's switch turned on.
    at_once: std::sync::atomic::AtomicBool,
    /// Held while a home's values are written, by the task and by energy
    /// turned off: a home turned off while its figures were worked out has
    /// none of them written after its values became unknown.
    writing: std::sync::Mutex<()>,
    /// The home each device in an energy role was in when last seen, and
    /// whether it gives a price: a device moved to another home touches
    /// both; a price device, changed or removed, every home.
    homes_of: std::sync::Mutex<HashMap<String, (String, bool)>>,
    /// Whether the building shares its solar now: a reading of any of its
    /// homes touches every one (sharing.rs).
    sharing: std::sync::atomic::AtomicBool,
    /// A test's step between a home's figures and the rest of its work.
    #[cfg(test)]
    pub(crate) test_between: std::sync::Mutex<Option<Between>>,
    /// A test's wall clock: a moment and the tokio instant it was set at.
    #[cfg(test)]
    test_wall: std::sync::Mutex<Option<(i64, tokio::time::Instant)>>,
}

/// A test's step between a home's figures and the rest of its work.
#[cfg(test)]
pub(crate) type Between = fn(&Arc<Core>, &str);

/// The home's figures at `now`.
pub(crate) async fn figures(core: &Arc<Core>, home: &str, now: i64) -> Result<Figures, ApiError> {
    let (p, tz, basis, silent, price, prices, own_power) = {
        let m = lock(&core.model);
        (
            as_home(&m, home),
            m.tz_of(home).clone(),
            basis(&m, home),
            silent_meters(&m, home, now),
            super::always_on::home_price(&m, home, m.tz_of(home)),
            super::price_devices(&m, home),
            own_power(&m, home),
        )
    };
    let day = tz.local_day(now);
    let midnight = tz.at_day_time(day, 0);
    let (month, always_on, usual_due, mut usual_kept, budget_kept) = {
        let mut homes = lock(&core.energy_device.homes);
        let k = homes.entry(home.to_owned()).or_default();
        let fresh = k.day == Some(day) && k.basis == basis;
        if !fresh {
            k.usual_kept.clear();
            k.usual_at = None;
        }
        let due = k.usual_at.is_none_or(|t| now - t >= USUAL_EVERY);
        let budget_due = k.budget_at.is_none_or(|t| now - t >= BUDGET_EVERY || t > now);
        (
            fresh.then_some(k.month),
            fresh.then_some(k.always_on),
            due,
            if due {
                std::mem::take(&mut k.usual_kept)
            } else {
                Default::default()
            },
            (!budget_due).then_some(k.budget),
        )
    };
    // The month's closed days, once a day and when what they rest on changed.
    let month = match month {
        Some(m) => m,
        None => {
            let first = crate::helpers::period_start(&tz, "month", now);
            if first < midnight {
                let v = use_of(core, &p, period(first, midnight)).await?;
                let (wh, cost, _) = totals(&v);
                Some((wh, cost))
            } else {
                None
            }
        }
    };
    let always_on = match always_on {
        Some(a) => a,
        None => {
            let (v, _) = super::always_on::figure(core, &p, now, now).await?;
            Some((
                v["watts"].as_f64(),
                v["estimated_watts"].as_f64().is_some_and(|w| w > 0.0),
            ))
        }
    };
    let today = use_of(core, &p, period(midnight, now.max(midnight + SECOND))).await?;
    // Water running, of the home's top-level water parts, as the live topic
    // counts it (docs/contracts/api.md, "Gas and water", Water running), and
    // each phase's load as it gives it.
    let snap = super::live::snapshot(core, home);
    let water = snap.water.map(|x| (x.minutes, x.since));
    let phases: Vec<(u8, f64)> = snap
        .phases
        .iter()
        .filter_map(|x| x.load.map(|l| (x.phase, l * 100.0)))
        .collect();
    // The capacity fee now, and solar against its forecast: one that fails
    // leaves its values unknown, never the rest.
    let capacity = match super::capacity::now_of(core, home, now).await {
        Ok(m) => m.as_ref().map(CapacityNow::of),
        Err(e) => {
            tracing::debug!("the Energy device of {home}: the capacity fee: {e}");
            None
        }
    };
    let solar_vs_forecast = super::solar_check::solar_vs_forecast(core, home, now).await;
    let budget = match budget_kept {
        Some(b) => b,
        None => budget_of(core, &p, now).await,
    };
    let (wh, cost, currency) = totals(&today);
    // Above usual every 5 minutes, by the cost with a price, else the energy;
    // with solar panels or a battery by the energy alone.
    let clock = super::usual::clock_of(&tz, now);
    let usual = if usual_due {
        let u = super::usual::of_day_kept(core, &p, &tz, (day, clock, now), &mut usual_kept).await?;
        let percent = u.and_then(|u| {
            match (cost, u.cost) {
                (Some(c), Some(uc)) if !own_power => above(c, uc),
                _ => None,
            }
            .or_else(|| above(wh, u.wh()))
        });
        Some((percent, u.map(|u| u.wh())))
    } else {
        None
    };
    // The price this hour as the home's tariffs price it (`GET /energy`'s
    // pricing).
    let hour = now - now.rem_euclid(HOUR);
    let price_now = super::always_on::mean_price(core, home, &tz, price, prices, (hour, hour + HOUR), now)
        .await?
        .map(|(x, _)| x);
    {
        let mut homes = lock(&core.energy_device.homes);
        let k = homes.entry(home.to_owned()).or_default();
        k.day = Some(day);
        k.basis = basis;
        k.month = month;
        k.always_on = always_on;
        if let Some(u) = usual {
            k.usual = u;
            k.usual_at = Some(now);
            k.usual_kept = usual_kept;
        }
        if budget_kept.is_none() {
            k.budget = budget;
            k.budget_at = Some(now);
            k.budget_pending = false;
        }
    }
    let (above_usual, usual_wh) = lock(&core.energy_device.homes)
        .get(home)
        .map_or((None, None), |k| k.usual);
    let (month_wh, month_cost) = match month {
        Some((w, c)) => (w + wh, c.zip(cost).map(|(a, b)| a + b)),
        None => (wh, cost),
    };
    let silent = {
        let mut homes = lock(&core.energy_device.homes);
        let k = homes.entry(home.to_owned()).or_default();
        let keys: Vec<(String, String)> = silent.iter().map(|(k, _)| k.clone()).collect();
        k.unavailable.retain(|x, _| keys.contains(x));
        silent
            .into_iter()
            .map(|(meter, since)| {
                let since = since.unwrap_or_else(|| *k.unavailable.entry(meter.clone()).or_insert(now));
                (meter, Some(since))
            })
            .collect()
    };
    Ok(Figures {
        energy_today: Some(wh),
        cost_today: cost,
        energy_month: Some(month_wh),
        cost_month: month_cost,
        currency,
        above_usual,
        usual_wh,
        from_ten: clock >= 10 * HOUR,
        always_on: always_on.and_then(|(w, _)| w),
        always_on_estimated: always_on.and_then(|(w, e)| w.map(|_| e)),
        silent,
        price_now,
        water,
        capacity,
        phases,
        solar_vs_forecast,
        budget,
    })
}

/// The home's budget left and its period's projected cost, from its
/// budget (budget.rs, `standing`) for the home as a whole; none while it
/// has no budget, or when it could not be read.
async fn budget_of(core: &Arc<Core>, p: &Principal, now: i64) -> Option<(Option<f64>, Option<f64>)> {
    let home = p.home.clone();
    let set = match core
        .db
        .call(move |dbs| super::budget::read(&dbs.home, &home))
        .await
    {
        Ok(s) => s,
        Err(e) => {
            tracing::debug!("the Energy device of {}: the budget: {e}", p.home);
            return None;
        }
    };
    let cost = set.cost?;
    // The goal is the budget card's, not the device's: left out here.
    let only = super::budget::Settings {
        cost: Some(cost),
        energy_wh: None,
    };
    match super::budget::standing(core, p, only, now).await {
        Ok(st) => st.budget.map(|b| (b.left, b.projected)),
        Err(e) => {
            tracing::debug!("the Energy device of {}: the budget: {}", p.home, e.message);
            None
        }
    }
}

/// The values of a home's figures, with how many of its alerts are active.
pub(crate) fn values_of(f: &Figures, active: usize) -> Vec<(&'static str, Data)> {
    let num = |x: Option<f64>, digits: i32| x.map_or(Data::Null, |x| Data::Number(super::round(x, digits)));
    vec![
        ("energy_today", num(f.energy_today, 0)),
        ("energy_month", num(f.energy_month, 0)),
        ("cost_today", num(f.cost_today, 2)),
        ("cost_month", num(f.cost_month, 2)),
        ("currency", f.currency.clone().map_or(Data::Null, Data::Text)),
        ("above_usual", num(f.above_usual, 0)),
        ("always_on", num(f.always_on, 0)),
        (
            "always_on_estimated",
            f.always_on_estimated.map_or(Data::Null, Data::Bool),
        ),
        ("meters_silent", Data::Number(f.silent.len() as f64)),
        ("price_now", num(f.price_now, 4)),
        ("active_alerts", Data::Number(active as f64)),
        (
            "water_continuous_minutes",
            f.water.map_or(Data::Null, |(m, _)| Data::Number(m as f64)),
        ),
        ("capacity_peak", num(f.capacity.map(|c| c.peak_kw), 3)),
        (
            "capacity_projected",
            num(f.capacity.and_then(|c| c.running).map(|r| r.2), 3),
        ),
        (
            "capacity_threshold",
            num(f.capacity.and_then(|c| c.running).map(|r| r.3), 3),
        ),
        (
            "phase_load",
            num(f.phases.iter().map(|x| x.1).reduce(f64::max), 0),
        ),
        (
            "solar_vs_forecast",
            num(f.solar_vs_forecast.map(|x| x * 100.0), 0),
        ),
        ("budget_left", num(f.budget.and_then(|b| b.0), 2)),
        ("budget_projected", num(f.budget.and_then(|b| b.1), 2)),
    ]
}

// ------------------------------------------------------------------ writing

/// What decides when a value is written: what was written last of each and
/// when, and what waits for its [`GAP`].
#[derive(Debug, Default)]
pub(crate) struct Gate {
    last: HashMap<&'static str, (Data, i64)>,
    held: HashMap<&'static str, Data>,
}

/// Whether `new` is to be written over `old`: a number that moved by at
/// least [`MOVE`] of it or crossed zero, a count, a boolean or a text that
/// changed, a value that came from or went to unknown.
pub(crate) fn moved(value: &str, old: &Data, new: &Data) -> bool {
    match (old, new) {
        (Data::Number(a), Data::Number(b)) => {
            if a == b {
                false
            } else if COUNTS.contains(&value) || a.signum() != b.signum() || *a == 0.0 || *b == 0.0 {
                true
            } else {
                (b - a).abs() >= MOVE * a.abs()
            }
        }
        (a, b) => a != b,
    }
}

impl Gate {
    /// The first moment a value that waits may be written.
    pub(crate) fn held_due(&self) -> Option<i64> {
        self.held
            .keys()
            .filter_map(|v| self.last.get(v).map(|(_, at)| at + GAP))
            .min()
    }

    /// Of a home's values now, those to write; one that moved within
    /// [`GAP`] of its last write waits, and the moment it may be written is
    /// answered.
    pub(crate) fn pass(
        &mut self,
        values: Vec<(&'static str, Data)>,
        now: i64,
    ) -> (Vec<(&'static str, Data)>, Option<i64>) {
        let mut out = Vec::new();
        let mut due: Option<i64> = None;
        for (value, data) in values {
            let write = match self.last.get(value) {
                // A value of a thing the home does not have is never written.
                None => !(data.is_null() && OPTIONAL.contains(&value)),
                Some((old, at)) => {
                    if !moved(value, old, &data) {
                        self.held.remove(value);
                        continue;
                    }
                    if now - at < GAP {
                        let at = at + GAP;
                        due = Some(due.map_or(at, |d| d.min(at)));
                        self.held.insert(value, data);
                        continue;
                    }
                    true
                }
            };
            if write {
                self.held.remove(value);
                self.last.insert(value, (data.clone(), now));
                out.push((value, data));
            }
        }
        (out, due)
    }
}

/// The readings of values of a home's Energy device.
fn readings(home: &str, values: Vec<(&'static str, Data)>, at: i64) -> Vec<proto::Reading> {
    values
        .into_iter()
        .map(|(value, data)| {
            let q = if data.is_null() {
                Quality::Unknown
            } else {
                Quality::Fresh
            };
            proto::Reading::new(home, PART, CAP, value, data)
                .quality(q)
                .at(at)
        })
        .collect()
}

/// Brings every home's Energy device up to date and looks at its alerts,
/// each home's worked out now: the moment a value that waits may be
/// written, if one does.
#[cfg(test)]
pub(crate) async fn tick(core: &Arc<Core>, now: i64) -> Option<i64> {
    tick_with(core, now, true).await.0
}

/// The homes with energy on and an Energy device; what any other kept goes.
fn homes_on(core: &Core) -> Vec<String> {
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.homes()
            .into_iter()
            .filter(|h| m.energy.on(&h.id) && of_home(&m, &h.id).is_some())
            .map(|h| h.id.clone())
            .collect()
    };
    lock(&core.energy_device.homes).retain(|h, _| homes.contains(h));
    homes
}

/// [`tick`], every home's figures worked out when `all`, else only those
/// that are due ([`Kept::waits`]): the moment a value that waits may be
/// written, and the next moment a home's figures are due by time.
pub(crate) async fn tick_with(core: &Arc<Core>, now: i64, all: bool) -> (Option<i64>, Option<i64>) {
    let homes = homes_on(core);
    let mut next: Option<i64> = None;
    let mut due_next: Option<i64> = None;
    let earliest = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    for home in &homes {
        if !all {
            let waits = {
                let mut homes = lock(&core.energy_device.homes);
                let k = homes.entry(home.clone()).or_default();
                k.waits(now)
            };
            if let Some((at, held)) = waits {
                due_next = earliest(due_next, at);
                // A value that waits is written at its moment, never rounded.
                next = earliest(next, held);
                continue;
            }
        }
        {
            let mut homes = lock(&core.energy_device.homes);
            homes.entry(home.clone()).or_default().touched = false;
        }
        let f = match figures(core, home, now).await {
            Ok(f) => f,
            Err(e) => {
                tracing::debug!("the Energy device of {home}: {}", e.message);
                // Tried again at the next minute, as every minute before.
                lock(&core.energy_device.homes)
                    .entry(home.clone())
                    .or_default()
                    .touched = true;
                due_next = earliest(due_next, Some(next_minute(now)));
                continue;
            }
        };
        #[cfg(test)]
        if let Some(between) = lock(&core.energy_device.test_between).take() {
            between(core, home);
        }
        // Turned off while its figures were worked out: nothing of them.
        if !super::switch::on(core, home) {
            lock(&core.energy_device.homes).remove(home);
            continue;
        }
        let active = super::alerts::evaluate(core, home, &f, now).await;
        let due = {
            let m = lock(&core.model);
            let (alerts_hold, alerts_until) = super::alerts::time_due(core, home);
            let homes = lock(&core.energy_device.homes);
            let k = homes.get(home);
            Due {
                every_minute: alerts_hold || by_time(&m, home, &f),
                at: earliest(k.and_then(|k| boundary(&m, home, k, now)), alerts_until),
            }
        };
        let held = {
            // Checked and written under `writing`, which energy turned off
            // takes too: its values become unknown after these, never before.
            let _w = lock(&core.energy_device.writing);
            if !super::switch::on(core, home) {
                lock(&core.energy_device.homes).remove(home);
                continue;
            }
            let (write, held) = {
                let mut homes = lock(&core.energy_device.homes);
                let k = homes.entry(home.clone()).or_default();
                k.worked = Some(now);
                k.due = due;
                k.gate.pass(values_of(&f, active), now)
            };
            if !write.is_empty() {
                core.module_readings(MODULE, readings(home, write, now));
            }
            held
        };
        next = earliest(next, held);
        due_next = earliest(
            due_next,
            if due.every_minute {
                Some(next_minute(now))
            } else {
                due.at
            },
        );
    }
    (next, due_next)
}

impl Kept {
    /// None when the home's figures are due at `now`: never worked out, an
    /// input changed, a boundary or a value that waits reached, or moving
    /// by time alone; else when they are due by time (taken on its minute;
    /// none until an input changes) and when a value that waits may be
    /// written (taken at that moment), apart.
    fn waits(&self, now: i64) -> Option<(Option<i64>, Option<i64>)> {
        let worked = self.worked?;
        // The clock went back past the last work-out: due now, not frozen
        // until it catches up.
        if now < worked {
            return None;
        }
        let minute = next_minute(worked);
        if self.touched || self.due.every_minute && now >= minute - SECOND {
            return None;
        }
        let held = self.gate.held_due();
        // A budget set or taken away is read at its next step.
        let budget = self
            .budget_pending
            .then(|| self.budget_at.map_or(now, |t| t + BUDGET_EVERY));
        let at = [self.due.at, self.due.every_minute.then_some(minute), budget]
            .into_iter()
            .flatten()
            .min();
        if at.is_some_and(|t| t <= now) || held.is_some_and(|t| t <= now) {
            return None;
        }
        Some((at, held))
    }
}

/// Whether a home's figures move by time alone, with no input changing:
/// a part with an estimate that counts now (on, or with a power when off,
/// or constant) or a load helper, water running, a running capacity
/// hour's projection, solar against its forecast, phases' loads (their
/// parts turn stale by time).
pub(crate) fn by_time(m: &Model, home: &str, f: &Figures) -> bool {
    f.water.is_some_and(|(_, since)| since.is_some())
        || f.capacity.is_some_and(|c| c.running.is_some())
        || !f.phases.is_empty()
        || f.solar_vs_forecast.is_some()
        || super::forecast::has_forecaster(m, home)
        || estimates_count(m, home)
}

/// Whether a part of the home with an estimate counts energy now, or the
/// home has a load helper: its energy grows by time alone.
fn estimates_count(m: &Model, home: &str) -> bool {
    m.devices.values().filter(|d| d.home == home).any(|d| {
        d.helper
            .as_ref()
            .and_then(|h| h.get("type"))
            .and_then(Json::as_str)
            == Some(super::LOAD)
            || d.parts.iter().any(|(part, o)| {
                o.estimate.is_some_and(|e| {
                    e.constant
                        || e.off_watts.is_some_and(|w| w > 0.0)
                        || m.values
                            .get(&(d.id.clone(), part.clone(), "onoff".to_owned(), "on".to_owned()))
                            .is_none_or(|v| v.data != Data::Bool(false))
                })
            })
    })
}

/// The first moment after the figures were worked out at `now` that
/// changes them by time, with no input changing: the home's local midnight
/// (today and the month begin again, a tariff takes over) and each hour
/// (the price this hour) where the home has a device in an energy role or
/// its price moves by them; the next step of above usual while it has a
/// usual, and 10:00 for far above usual; the next step of the budget while
/// it has one; the moment a meter of the whole home turns silent. None for
/// a home with nothing that moves by time: it does no work until an input
/// changes.
pub(crate) fn boundary(m: &Model, home: &str, k: &Kept, now: i64) -> Option<i64> {
    let tz = m.tz_of(home);
    let day = tz.local_day(now);
    let midnight = tz.at_day_time(day + 1, 0);
    let device = super::switch::has_energy_device(m, home);
    let (moves_by_hour, coming) = price_moves(m, home, day);
    let mut at: Vec<i64> = Vec::new();
    if device || coming {
        at.push(midnight);
    }
    if device || moves_by_hour {
        at.push(now - now.rem_euclid(HOUR) + HOUR);
    }
    if k.usual.1.is_some() {
        at.extend(k.usual_at.map(|t| t + USUAL_EVERY));
        let ten = tz.at_day_time(day, 0) + 10 * HOUR;
        if now < ten {
            at.push(ten);
        }
    }
    if k.budget.is_some() {
        at.extend(k.budget_at.map(|t| t + BUDGET_EVERY));
    }
    at.extend(next_silent(m, home, now));
    at.into_iter().filter(|t| *t > now).min()
}

/// Whether the home's electricity price moves by the hour today (a band, a
/// device's price), and whether another tariff takes over on a later day.
fn price_moves(m: &Model, home: &str, day: i64) -> (bool, bool) {
    let Some((t, _)) = m.tariffs.of(home) else {
        return (false, false);
    };
    let list = t.of(super::tariffs::ELECTRICITY);
    let hourly = super::tariffs::in_force(list, day)
        .is_some_and(|i| !matches!(list[i].price, super::tariffs::Price::Fixed(_)));
    let coming = list.iter().any(|x| x.valid_from.is_some_and(|d| d > day));
    (hourly, coming)
}

/// The next moment a meter of the whole home that is heard turns silent
/// ([`SILENT`] after it was last heard).
fn next_silent(m: &Model, home: &str, now: i64) -> Option<i64> {
    home_meters(m, home)
        .into_iter()
        .filter_map(|(device, part)| {
            [("energy_meter", "imported"), ("power_measurement", "power")]
                .into_iter()
                .filter_map(|(cap, v)| {
                    m.values
                        .get(&(device.clone(), part.clone(), cap.to_owned(), v.to_owned()))
                        .map(|s| s.at)
                })
                .max()
        })
        .map(|heard| heard + SILENT)
        .filter(|t| *t > now)
        .min()
}

/// The capabilities whose readings the figures read: a reading of one of a
/// home's devices touches that home's; a price's or the grid's mix touches
/// every home's.
const INPUTS: [&str; 14] = [
    "energy_meter",
    "power_measurement",
    "ev_charger",
    "energy_storage",
    "onoff",
    "level",
    "color",
    "color_temperature",
    "water_meter",
    "gas_meter",
    "heat_meter",
    super::forecast::CAPABILITY,
    super::PRICE.0,
    "grid_mix",
];

/// Of [`INPUTS`], what a part with an estimate is counted by: its switch,
/// its level and its colour.
const SWITCHED: [&str; 4] = ["onoff", "level", "color", "color_temperature"];

/// Readings reached the model (`Core::module_readings`, the values `keys`
/// reported): the homes whose figures read them are touched, and the task
/// works them out at the next minute.
pub fn on_readings(core: &Arc<Core>, keys: &[crate::model::ValueKey]) {
    if !core
        .energy_device
        .running
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let mut all = false;
    let mut homes: Vec<String> = Vec::new();
    {
        let m = lock(&core.model);
        for k in keys.iter().filter(|k| INPUTS.contains(&k.2.as_str())) {
            if k.2 == super::PRICE.0 || k.2 == "grid_mix" {
                all = true;
                break;
            }
            // A light's switch, level or colour counts only for a part
            // with an estimate.
            if SWITCHED.contains(&k.2.as_str())
                && m.devices
                    .get(&k.0)
                    .and_then(|d| d.parts.get(&k.1))
                    .is_none_or(|o| o.estimate.is_none())
            {
                continue;
            }
            // A home with energy on; in a building that shares its solar,
            // any home of it, whatever its own switch: every flat's cost
            // reads the common areas' meters and the other flats'.
            let sharing = core
                .energy_device
                .sharing
                .load(std::sync::atomic::Ordering::Relaxed);
            if let Some(h) = m
                .device_home(&k.0)
                .filter(|h| m.energy.on(h) || sharing && m.building.homes.contains_key(*h))
                && !homes.iter().any(|x| x == h)
            {
                homes.push(h.to_owned());
            }
        }
    }
    if all {
        touch_all(core);
    } else if !homes.is_empty() {
        for h in homes {
            touch_home_quietly(core, &h);
        }
        core.energy_device.wake.notify_one();
    }
}

/// A device changed: its home's figures are worked out again.
pub fn touch_device(core: &Core, device: &str) {
    if !core
        .energy_device
        .running
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    // Its home now, whether it is in an energy role, whether it gives a
    // price (every home's figures read one), and the home it was in.
    let (home, role, price) = {
        let m = lock(&core.model);
        let d = m.devices.get(device);
        (
            d.map(|d| d.home.clone()),
            d.is_some_and(super::switch::energy_device),
            d.is_some_and(|d| d.part_capability(super::PRICE.1, super::PRICE.0).is_some()),
        )
    };
    let was = {
        let mut homes_of = lock(&core.energy_device.homes_of);
        match (&home, role) {
            (Some(h), true) => homes_of.insert(device.to_owned(), (h.clone(), price)),
            _ => homes_of.remove(device),
        }
    };
    // A price device, or one that was until it changed or went.
    if price || was.as_ref().is_some_and(|(_, p)| *p) {
        return touch_all(core);
    }
    let mut touched = false;
    for h in [home, was.map(|(h, _)| h)].into_iter().flatten() {
        touch_home_quietly(core, &h);
        touched = true;
    }
    if touched {
        core.energy_device.wake.notify_one();
    }
}

/// `home`'s figures are worked out again at the next minute: one of its
/// energy settings changed (the phases, the main fuse, an hour's fix, rows
/// brought in, its holiday area, its days to be made again).
pub fn touch_home(core: &Core, home: &str) {
    if !core
        .energy_device
        .running
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    touch_home_quietly(core, home);
    core.energy_device.wake.notify_one();
}

/// Marks `home` touched without waking the task; with shared solar, every
/// home of the building (their figures read each other's meters).
fn touch_home_quietly(core: &Core, home: &str) {
    let sharing = core
        .energy_device
        .sharing
        .load(std::sync::atomic::Ordering::Relaxed);
    // The home, and with shared solar every home of its building; those
    // with energy on.
    let homes: Vec<String> = {
        let m = lock(&core.model);
        let mut v = vec![home.to_owned()];
        if sharing && m.building.homes.contains_key(home) {
            v.extend(m.building.homes.keys().filter(|h| *h != home).cloned());
        }
        v.retain(|h| m.energy.on(h));
        v
    };
    let mut kept = lock(&core.energy_device.homes);
    for h in homes {
        kept.entry(h).or_default().touched = true;
    }
}

/// Whether the building shares its solar now (sharing.rs, set and taken
/// away): every home of it is touched by a reading of any of them, and
/// each is worked out again now.
pub fn sharing_changed(core: &Core, on: bool) {
    core.energy_device
        .sharing
        .store(on, std::sync::atomic::Ordering::Relaxed);
    touch_all(core);
}

/// The devices in an energy role and their homes, as the task begins to
/// follow them.
fn know_homes(core: &Core) {
    let known: HashMap<String, (String, bool)> = {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| super::switch::energy_device(d))
            .map(|d| {
                let price = d.part_capability(super::PRICE.1, super::PRICE.0).is_some();
                (d.id.clone(), (d.home.clone(), price))
            })
            .collect()
    };
    *lock(&core.energy_device.homes_of) = known;
}

/// Every home's figures are worked out again: a tariff, a time zone, a
/// place, a price or the grid's mix, an alert's settings changed.
pub fn touch_all(core: &Core) {
    for k in lock(&core.energy_device.homes).values_mut() {
        k.touched = true;
    }
    core.energy_device.wake.notify_one();
}

/// Every home's figures are worked out again at once, not at the next
/// minute: an alert's settings changed or was answered, a switch turned on.
pub fn touch_now(core: &Core) {
    core.energy_device
        .at_once
        .store(true, std::sync::atomic::Ordering::SeqCst);
    touch_all(core);
}

/// The home's budget was set or taken away: read again at the budget's next
/// step, as every 5 minutes before.
pub fn budget_changed(core: &Core, home: &str) {
    if let Some(k) = lock(&core.energy_device.homes).get_mut(home) {
        k.budget_pending = true;
    }
    core.energy_device.wake.notify_one();
}

/// Wakes the task at once, and starts it if a home has energy on and it
/// does not run.
pub fn wake(core: &Arc<Core>) {
    touch_now(core);
    start_task(core);
}

/// Energy turned off in `home`: what its figures kept goes, and its Energy
/// device's values become unknown, so that a rule that reads them neither
/// fires nor holds (docs/contracts/rules.md, "A value with no reading").
pub fn off(core: &Arc<Core>, home: &str) {
    let _w = lock(&core.energy_device.writing);
    lock(&core.energy_device.homes).remove(home);
    unknown(core, home);
}

/// A home removed, or energy off in it without its device kept: what its
/// figures kept goes, under `writing` as for [`off`], its values untouched.
pub fn forget(core: &Core, home: &str) {
    let _w = lock(&core.energy_device.writing);
    lock(&core.energy_device.homes).remove(home);
}

/// The values of `home`'s Energy device that are known become unknown;
/// nothing for a home without one.
fn unknown(core: &Arc<Core>, home: &str) {
    let known: Vec<&'static str> = {
        let m = lock(&core.model);
        let Some(id) = of_home(&m, home) else { return };
        values_of(&Figures::default(), 0)
            .into_iter()
            .map(|(v, _)| v)
            .filter(|v| {
                m.values
                    .get(&(id.clone(), PART.to_owned(), CAP.to_owned(), (*v).to_owned()))
                    .is_some_and(|s| !s.data.is_null())
            })
            .collect()
    };
    if known.is_empty() {
        return;
    }
    let values = known.into_iter().map(|v| (v, Data::Null)).collect();
    core.module_readings(MODULE, readings(home, values, now_ms()));
}

/// At the program's start: the Energy device of each home with energy off
/// has its values unknown (a home turned off by the upgrade), and the task
/// starts if a home has energy on: it makes the devices that are missing,
/// then works each home's figures out when they are due, on the minute.
pub fn start(core: &Arc<Core>) {
    let off: Vec<String> = {
        let m = lock(&core.model);
        m.homes()
            .into_iter()
            .filter(|h| !m.energy.on(&h.id))
            .map(|h| h.id.clone())
            .collect()
    };
    for h in off {
        unknown(core, &h);
    }
    start_task(core);
}

/// Starts the task, once, if a home has energy on.
pub fn start_task(core: &Arc<Core>) {
    use std::sync::atomic::Ordering;
    if !super::switch::any(core) || core.energy_device.running.swap(true, Ordering::SeqCst) {
        return;
    }
    // The homes there are now get theirs before anything answers.
    ensure(core);
    know_homes(core);
    let core = core.clone();
    tokio::spawn(async move { run(core).await });
}

async fn run(core: Arc<Core>) {
    use std::sync::atomic::Ordering;
    let _ = super::alerts::load(&core).await;
    // Whether the building shares its solar now (sharing.rs).
    match core.db.call(|dbs| super::sharing::current(&dbs.home)).await {
        Ok(on) => core.energy_device.sharing.store(on, Ordering::Relaxed),
        Err(e) => tracing::warn!("the Energy device: whether solar is shared: {e}"),
    }
    // Worked out at once; then when due, on the minute.
    let mut at = wall(&core);
    // When it last worked: a clock set back past it makes the work due now.
    let mut last = i64::MIN;
    loop {
        if !super::switch::any(&core) {
            core.energy_device.running.store(false, Ordering::SeqCst);
            // Turned on meanwhile: this task goes on.
            if !super::switch::any(&core) || core.energy_device.running.swap(true, Ordering::SeqCst) {
                return;
            }
        }
        let now = wall(&core);
        if now < last {
            at = now;
        }
        if core.makes_past() {
            // The figures of a moment a demo's story passes are nobody's,
            // and no alert is of it: all is worked out once it is told.
            at = now + SECOND;
        } else if now >= at {
            last = now;
            ensure(&core);
            let (held, due) = tick_with(&core, now, false).await;
            // A moment due by time is taken on its minute, as every figure
            // was before; a value that waits at its moment.
            let due = due.map(|d| if d % MINUTE == 0 { d } else { next_minute(d) });
            at = [held, due].into_iter().flatten().min().unwrap_or(i64::MAX);
        }
        let now = wall(&core);
        // At most a minute: the due moments are the wall clock's, and a clock
        // set anew (after a start without one) is seen within the minute.
        // A wake that finds nothing due compares moments and reads nothing.
        let sleep = (at.saturating_sub(now)).clamp(0, MINUTE) as u64;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(sleep)) => {}
            // An input changed: its figures at the next minute; an alert's
            // settings or a switch turned on, at once.
            _ = core.energy_device.wake.notified() => {
                at = if core.energy_device.at_once.swap(false, Ordering::SeqCst) {
                    wall(&core)
                } else {
                    at.min(next_minute(wall(&core)))
                };
            }
            _ = core.stop.notified() => return,
        }
    }
}

/// The wall clock the task reads (ms since 1970); a test's in its place:
/// a moment then, moving with tokio's clock, which a test may pause.
fn wall(core: &Core) -> i64 {
    #[cfg(test)]
    if let Some((at, then)) = *lock(&core.energy_device.test_wall) {
        let gone = tokio::time::Instant::now().saturating_duration_since(then);
        return at + i64::try_from(gone.as_millis()).unwrap_or(0);
    }
    let _ = core;
    now_ms()
}

/// A test's wall clock for the task: `at` now, moving with tokio's clock.
#[cfg(test)]
pub(crate) fn test_wall(core: &Core, at: i64) {
    *lock(&core.energy_device.test_wall) = Some((at, tokio::time::Instant::now()));
}

/// The next whole minute after `t`.
fn next_minute(t: i64) -> i64 {
    (t / MINUTE + 1) * MINUTE
}

/// The task as running, for a test that drives [`tick_with`] itself: the
/// readings touch the homes they are of.
#[cfg(test)]
pub(crate) fn test_running(core: &Core) {
    core.energy_device
        .running
        .store(true, std::sync::atomic::Ordering::SeqCst);
}

/// When a home's figures were last worked out.
#[cfg(test)]
pub(crate) fn worked_at(core: &Core, home: &str) -> Option<i64> {
    lock(&core.energy_device.homes).get(home).and_then(|k| k.worked)
}

/// Whether the task runs.
#[cfg(test)]
pub(crate) fn running(core: &Core) -> bool {
    core.energy_device
        .running
        .load(std::sync::atomic::Ordering::SeqCst)
}
