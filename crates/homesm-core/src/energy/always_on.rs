//! Always on (`GET /energy/always-on`, docs/contracts/api.md, "Energy"):
//! what the home draws all the time, over the 7 days of its time zone
//! before the day asked, worked out when asked from the statistics and the
//! estimates; nothing is kept.
//!
//! From the meter of the whole home when the person may see it and it has a
//! figure: the median of its days' lowest 5-minute means of power, or, for a
//! meter of energy only, of its nights' quietest three hours. Otherwise the
//! sum of the parts' own figures the person may see, measured and estimated
//! apart. Each part's own figure is got the same way from its own rows, or
//! from its estimate: its power when off, or the watts of a constant
//! estimate or a load helper (constant.rs). The largest parts are named, and
//! with a meter what they leave unexplained.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Query, State};
use homesm_base::time::{DAY, HOUR, SECOND, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::roles::Role;
use super::{AHEAD, Hourly, PriceDevice, PriceRow, can_estimate, constant, has, meter_of, round};
use crate::api::{ApiError, Auth, Principal, R, ok};
use crate::core::{Core, lock};
use crate::history::{self, StatRow};
use crate::model::{DeviceRec, Model, Right};

/// The closed days of the home's time zone the figure rests on, before the
/// day asked.
pub const WINDOW_DAYS: i64 = 7;
/// The parts named, the largest first.
pub const MAX_NAMED: usize = 10;
/// The hours of a year, for the yearly energy.
const YEAR_HOURS: f64 = 8_760.0;
/// A quiet run of a meter of energy only starts from 22:00 to 04:00 local
/// (so it ends by 07:00), in milliseconds since midnight.
const NIGHT_FROM: i64 = 22 * HOUR;
const NIGHT_TO: i64 = 4 * HOUR;
/// The whole consecutive hours of a quiet run.
const QUIET_HOURS: i64 = 3;

#[derive(Deserialize)]
pub(super) struct AlwaysOnQuery {
    at: Option<String>,
}

/// How a figure is got.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    /// The lowest 5-minute means of this power value.
    Power(i64),
    /// The quietest three night hours of this energy value.
    QuietHours(i64),
    /// An estimate's power when off.
    OffWatts(f64),
    /// A constant estimate's or a load helper's watts.
    Constant(f64),
}

impl How {
    fn estimated(&self) -> bool {
        matches!(self, How::OffWatts(_) | How::Constant(_))
    }

    fn word(&self) -> &'static str {
        match self {
            How::Power(_) => "power",
            How::QuietHours(_) => "quiet_hours",
            How::OffWatts(_) => "off_watts",
            How::Constant(_) => "constant",
        }
    }
}

/// A part with a figure of its own.
#[derive(Debug, Clone)]
struct Part {
    device: String,
    part: String,
    how: How,
    /// Named to the asker: not when it is in a room given to someone else
    /// (rooms.rs), for an asker who does not administer the home.
    named: bool,
}

/// A figure: its watts, and how many days (or nights) it rests on; 0 for
/// an estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Figure {
    pub watts: f64,
    pub days: usize,
}

/// The window: the [`WINDOW_DAYS`] local days before the day that holds
/// `at`, from the midnight that many days before to the midnight that
/// begins that day. A day the clocks change is one day.
pub(super) fn window(tz: &TimeZone, at: i64) -> (i64, i64) {
    let day = tz.local_day(at);
    (tz.at_day_time(day - WINDOW_DAYS, 0), tz.at_day_time(day, 0))
}

/// The median of figures, and how many there were; none of none.
pub(super) fn median(mut xs: Vec<f64>) -> Option<Figure> {
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(f64::total_cmp);
    let n = xs.len();
    let watts = if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    };
    Some(Figure { watts, days: n })
}

/// A power value's figure from its rows of the window (5-minute rows; the
/// hourly rows that stand for them where they are no longer kept): each
/// local day's lowest mean, passing over a row with any flag and a mean
/// below 0 W (energy returned), and for the home's meter (`meter`) one of
/// 0 W too (a power cut); a device's part at 0 W draws nothing when off,
/// which counts. The median of the days'.
pub(super) fn by_power(rows: &[StatRow], tz: &TimeZone, meter: bool) -> Option<Figure> {
    let mut lows: BTreeMap<i64, f64> = BTreeMap::new();
    for r in rows {
        let Some(x) = r.mean.filter(|x| x.is_finite()) else {
            continue;
        };
        if r.flags != 0 || x < 0.0 || (meter && x <= 0.0) {
            continue;
        }
        let low = lows.entry(tz.local_day(r.start)).or_insert(x);
        *low = low.min(x);
    }
    median(lows.into_values().collect())
}

/// An energy value's figure from its hourly rows of the window: for each
/// night (the one whose morning is a day of the window), the three whole
/// consecutive hours with the least energy that start from 22:00 to 04:00
/// local, an hour with a flag or with no row breaking a run, their energy
/// over 3 h; for the home's meter (`meter`) a run of 0 Wh is passed over (a
/// home battery covered the night), as a mean of 0 W is by power. The median
/// of the nights'.
pub(super) fn by_quiet_hours(rows: &[StatRow], tz: &TimeZone, meter: bool) -> Option<Figure> {
    let hours: BTreeMap<i64, Option<f64>> = rows
        .iter()
        .map(|r| (r.start, r.sum.filter(|x| x.is_finite() && r.flags == 0)))
        .collect();
    let mut nights: BTreeMap<i64, f64> = BTreeMap::new();
    for &start in hours.keys() {
        let local = start + tz.offset_at(start) * SECOND;
        let of_day = local.rem_euclid(DAY);
        if of_day < NIGHT_FROM && of_day > NIGHT_TO {
            continue;
        }
        let run: Option<f64> = (0..QUIET_HOURS)
            .map(|k| hours.get(&(start + k * HOUR)).copied().flatten())
            .sum();
        let Some(wh) = run.filter(|wh| !meter || *wh > 0.0) else {
            continue;
        };
        let watts = wh / QUIET_HOURS as f64;
        // The night's morning: noon after a start in the evening, before one
        // in the small hours.
        let quiet = nights.entry((local + DAY / 2).div_euclid(DAY)).or_insert(watts);
        *quiet = quiet.min(watts);
    }
    median(nights.into_values().collect())
}

/// A home's own device (not a helper, a list, another home's or the home's
/// Energy device).
fn own(d: &DeviceRec) -> bool {
    !matches!(
        d.module.as_str(),
        crate::helpers::MODULE | crate::lists::MODULE | crate::homes::MODULE | super::device::MODULE
    )
}

/// The home's parts in the roles always on reads (energy/roles.rs, each
/// part's effective role, as `GET /energy` counts it): its grid and home
/// parts, which have no figure of their own, and whether it has a solar or
/// a battery part or one whose question asks that.
pub(super) struct HomeParts<'a> {
    pub grid: Vec<Meter<'a>>,
    pub home: Vec<Meter<'a>>,
    /// Its solar and battery parts, which have no figure of their own
    /// either.
    pub sun: Vec<Meter<'a>>,
    pub sun_or_battery: bool,
}

/// A part of the home's meter: its device, its part, and whether it counts
/// the other way round (`invert`).
#[derive(Clone, Copy)]
pub(super) struct Meter<'a> {
    pub device: &'a DeviceRec,
    pub part: &'a str,
    pub invert: bool,
}

impl<'a> HomeParts<'a> {
    pub(super) fn of(m: &'a Model, home: &str) -> Self {
        let set = super::roles::SetRoles::of(m, home);
        let mut out = HomeParts {
            grid: Vec::new(),
            home: Vec::new(),
            sun: Vec::new(),
            sun_or_battery: false,
        };
        let mut devices: Vec<&DeviceRec> = m.devices.values().filter(|d| d.home == home && own(d)).collect();
        devices.sort_by(|a, b| a.id.cmp(&b.id));
        for d in devices {
            for x in &d.info.parts {
                let e = super::roles::effective(m, d, &x.part, &set);
                let sun = |r: Option<Role>| matches!(r, Some(Role::Solar | Role::Battery));
                out.sun_or_battery |= sun(e.asked) || (!e.nowhere() && sun(e.role));
                if e.nowhere() {
                    continue;
                }
                let meter = Meter {
                    device: d,
                    part: &x.part,
                    invert: e.invert,
                };
                match e.role {
                    Some(Role::Grid) => out.grid.push(meter),
                    Some(Role::Home) => out.home.push(meter),
                    Some(Role::Solar | Role::Battery) => out.sun.push(meter),
                    _ => {}
                }
            }
        }
        out
    }

    /// Its grid and home parts.
    pub(super) fn whole(&self) -> impl Iterator<Item = &Meter<'a>> {
        self.grid.iter().chain(&self.home)
    }

    /// The home's meter for always on (docs/contracts/api.md, "Always
    /// on"): its home parts, else its grid parts, netted as one, but only
    /// in a home with no solar and no battery part and none waiting for
    /// that question (with them the grid's lows are not the home's).
    fn meter(&self) -> &[Meter<'a>] {
        if !self.home.is_empty() {
            &self.home
        } else if self.sun_or_battery {
            &[]
        } else {
            &self.grid
        }
    }
}

/// The value of one of a home's meters, by its id.
fn value(m: &Model, device: &str, part: &str, cap: &str, value: &str) -> Option<i64> {
    m.value_ids
        .get(&(
            device.to_owned(),
            part.to_owned(),
            cap.to_owned(),
            value.to_owned(),
        ))
        .copied()
}

/// One way the home's meter is read: by its power (`hour` false) or its
/// energy's quiet hours, each of its parts' values with the sign it adds
/// with (a part that counts the other way round, its power negated).
#[derive(Debug, Clone)]
struct Way {
    hour: bool,
    values: Vec<(i64, f64)>,
}

impl Way {
    fn how(&self) -> How {
        let v = self.values.first().map_or(0, |x| x.0);
        if self.hour {
            How::QuietHours(v)
        } else {
            How::Power(v)
        }
    }
}

/// How the home's meter is read: by its parts' power when each measures
/// power, and by their energy's quiet hours when each counts energy, the
/// second when the first gives no figure.
fn meter_ways(m: &Model, parts: &[Meter]) -> Vec<Way> {
    if parts.is_empty() {
        return Vec::new();
    }
    let power: Option<Vec<(i64, f64)>> = parts
        .iter()
        .map(|x| {
            has(x.device, x.part, "power_measurement")
                .then(|| value(m, &x.device.id, x.part, "power_measurement", "power"))
                .flatten()
                .map(|v| (v, if x.invert { -1.0 } else { 1.0 }))
        })
        .collect();
    let energy: Option<Vec<(i64, f64)>> = parts
        .iter()
        .map(|x| {
            meter_of(x.device, x.part)
                .and_then(|(cap, v)| {
                    // Counted the other way round, it draws what it says it
                    // gives.
                    let v = if x.invert && cap == "energy_meter" {
                        "exported"
                    } else {
                        v
                    };
                    value(m, &x.device.id, x.part, cap, v)
                })
                .map(|v| (v, 1.0))
        })
        .collect();
    power
        .map(|values| Way { hour: false, values })
        .into_iter()
        .chain(energy.map(|values| Way { hour: true, values }))
        .collect()
}

/// The rows of several values added up, start by start: only the starts
/// all of them have, each value's figures with its sign, the flags of any.
fn summed<'r>(rows: impl Fn(i64) -> &'r [StatRow], values: &[(i64, f64)]) -> Vec<StatRow> {
    if let [(v, sign)] = values
        && *sign == 1.0
    {
        return rows(*v).to_vec();
    }
    let add = |a: Option<f64>, b: Option<f64>, sign: f64| Some(a? + sign * b?);
    let mut by: BTreeMap<i64, (StatRow, usize)> = BTreeMap::new();
    for (k, &(v, sign)) in values.iter().enumerate() {
        for r in rows(v) {
            let e = by.entry(r.start).or_insert_with(|| {
                let mut z = *r;
                z.mean = Some(0.0);
                z.sum = Some(0.0);
                z.flags = 0;
                (z, 0)
            });
            // A value's second row of a start is not added again.
            if e.1 != k {
                continue;
            }
            e.0.mean = add(e.0.mean, r.mean, sign);
            e.0.sum = add(e.0.sum, r.sum, sign);
            e.0.flags |= r.flags;
            e.1 += 1;
        }
    }
    by.into_values()
        .filter(|(_, n)| *n == values.len())
        .map(|(r, _)| r)
        .collect()
}

/// How a part that counts energy or measures power is read: by its power,
/// else by its energy's quiet hours.
fn measured(m: &Model, d: &DeviceRec, part: &str) -> Option<How> {
    if has(d, part, "power_measurement") {
        value(m, &d.id, part, "power_measurement", "power").map(How::Power)
    } else {
        meter_of(d, part)
            .and_then(|(cap, v)| value(m, &d.id, part, cap, v))
            .map(How::QuietHours)
    }
}

/// The parts `p` may see that have a figure of their own: a part `/energy`
/// counts as a meter, or, on a device with none, a part that measures power
/// (a home battery's aside); an estimate's power when off; a constant
/// estimate; a load helper. Not the home's grid and home parts (`skip`),
/// and not the parts beside a device's meter that only measure power (its
/// phases).
/// A part in a room given to someone else is counted and not named
/// (Decision 27, rooms.rs).
fn parts_of(m: &Model, p: &Principal, skip: &[(&str, &str)]) -> Vec<Part> {
    let mut out = Vec::new();
    let named = super::rooms::named_to(m, p);
    let set = super::roles::SetRoles::of(m, &p.home);
    // A part that uses energy where it counts (a consumer or a charger, not
    // waiting, excluded, a phase or found and not used).
    let uses = |d: &DeviceRec, part: &str| {
        let e = super::roles::effective(m, d, part, &set);
        // A load helper draws its watts all the time, and an estimate is a
        // part that uses energy: consumers, unless excluded.
        let estimated = constant::estimate_watts(d, part).is_some()
            || d.parts.get(part).is_some_and(|o| o.estimate.is_some());
        if constant::load_watts(d).is_some() || (estimated && e.role.is_none() && !e.excluded) {
            return Some(super::roles::Effective {
                role: Some(Role::Consumer),
                source: super::roles::Source::Set,
                asked: None,
                phase_of: None,
                found: None,
                parent: super::roles::stored(m, &d.id, part).and_then(|e| e.parent.clone()),
                invert: false,
                excluded: false,
            });
        }
        (!e.nowhere() && matches!(e.role, Some(Role::Consumer | Role::Charger))).then_some(e)
    };
    // At the top for the person, as `GET /energy` shows the tree: no part
    // above it that they may see and that uses energy (a plug under an
    // unseen, excluded or removed circuit is at the top).
    let top = |e: &super::roles::Effective| {
        let mut next = e.parent.clone();
        for _ in 0..super::roles::MAX_LEVELS {
            let Some(r) = next.take() else { return true };
            let Some(up) = m.devices.get(&r.device).filter(|x| x.home == p.home) else {
                return true;
            };
            match uses(up, &r.part) {
                Some(_) if p.device_right(m, &up.id) >= Right::See => return false,
                Some(ue) => next = ue.parent,
                None => {
                    next = super::roles::effective(m, up, &r.part, &set).parent;
                }
            }
        }
        true
    };
    for d in m.devices.values() {
        if d.home != p.home || p.device_right(m, &d.id) < Right::See {
            continue;
        }
        let named = named(d);
        let mut put = |part: &str, how: Option<How>| {
            // Only the top-level consumers and chargers count here.
            if !uses(d, part).is_some_and(|e| top(&e)) {
                return;
            }
            if let Some(how) = how {
                out.push(Part {
                    device: d.id.clone(),
                    part: part.to_owned(),
                    how,
                    named,
                });
            }
        };
        if let Some(w) = constant::load_watts(d) {
            put(constant::LOAD_PART, Some(How::Constant(w)));
            continue;
        }
        if !own(d) {
            continue;
        }
        let ids: Vec<&str> = d.info.parts.iter().map(|x| x.part.as_str()).collect();
        // A device with no meter whose total and its phases all measure
        // power counts each of them; the roles (the parts' parent tree)
        // tell a total from its phases.
        let meters = ids.iter().any(|id| meter_of(d, id).is_some());
        for id in ids {
            let how = if skip.contains(&(d.id.as_str(), id)) {
                None
            } else if meter_of(d, id).is_some()
                || (!meters && has(d, id, "power_measurement") && !has(d, id, "energy_storage"))
            {
                measured(m, d, id)
            } else if let Some(w) = constant::estimate_watts(d, id) {
                Some(How::Constant(w))
            } else if can_estimate(d, id) {
                d.parts
                    .get(id)
                    .and_then(|o| o.estimate)
                    .and_then(|e| e.off_watts)
                    .filter(|w| *w > 0.0)
                    .map(How::OffWatts)
            } else {
                None
            };
            put(id, how);
        }
    }
    out
}

/// The home's price per kWh and its currency, when it has one.
/// The home's electricity tariffs (its own or the installation's default),
/// as `GET /energy` prices by them; none without any.
pub(super) fn home_price(m: &Model, home: &str, tz: &TimeZone) -> Option<super::tariffs::Pricing> {
    m.tariffs
        .of(home)
        .and_then(|(t, _)| super::tariffs::Pricing::new(&t, tz.clone()))
}

pub(super) async fn always_on(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Query(q): Query<AlwaysOnQuery>,
) -> R {
    let now = now_ms();
    let at =
        q.at.as_deref()
            .map(|a| super::instant("/at", a))
            .transpose()?
            .unwrap_or(now)
            .min(now);
    ok(figure(&core, &p, at, now).await?.0)
}

/// What a figure rests on, to tell whether two may be set side by side:
/// where it comes from, and the fewest days (nights) of rows of their own
/// kind any measured part of it rests on: a power figure's 5-minute rows
/// alone, never the hourly means that stand for those no longer kept; quiet
/// hours' hourly rows. 0 for a figure of estimates alone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Basis {
    pub source: &'static str,
    pub method: Option<&'static str>,
    pub days: usize,
}

/// The answer of `GET /energy/always-on` that `p` is given at `at`, and
/// what it rests on, for the core's own use too (energy/headline.rs).
pub(super) async fn figure(
    core: &Arc<Core>,
    p: &Principal,
    at: i64,
    now: i64,
) -> Result<(Json, Basis), ApiError> {
    let (tz, price, meter, parts, prices) = {
        let m = lock(&core.model);
        let roles = HomeParts::of(&m, &p.home);
        let home = roles.meter();
        // The home's figures, as `GET /energy` gives them (Decision 25): to
        // someone who may see a grid part, in a home with none a home part.
        let sees = |x: &Meter| p.device_right(&m, &x.device.id) >= Right::See;
        let whole = if roles.grid.is_empty() {
            roles.home.iter().any(sees)
        } else {
            roles.grid.iter().any(sees)
        };
        let meter = if whole { meter_ways(&m, home) } else { Vec::new() };
        let skip: Vec<(&str, &str)> = roles
            .whole()
            .chain(&roles.sun)
            .map(|x| (x.device.id.as_str(), x.part))
            .collect();
        let parts = parts_of(&m, p, &skip);
        // The price devices as `/energy` finds them.
        let prices = super::price_devices(&m, &p.home);
        let tz = m.tz_of(&p.home).clone();
        (tz.clone(), home_price(&m, &p.home, &tz), meter, parts, prices)
    };
    let (from, to) = window(&tz, at);
    let mut reads: Vec<(i64, bool)> = parts
        .iter()
        .map(|x| x.how)
        .filter_map(|h| match h {
            How::Power(v) => Some((v, false)),
            How::QuietHours(v) => Some((v, true)),
            _ => None,
        })
        .chain(
            meter
                .iter()
                .flat_map(|w| w.values.iter().map(|(v, _)| (*v, w.hour))),
        )
        .collect();
    reads.sort_unstable();
    reads.dedup();
    let shared = core.history.clone();
    // Each read's rows, and for 5-minute rows asked further back than they
    // are kept, from when they are (the hourly rows before stand for them).
    let rows: HashMap<(i64, bool), (Vec<StatRow>, Option<i64>)> = core
        .db
        .call(move |dbs| {
            // The rows stored and what is not written yet, together.
            let mut out = HashMap::new();
            for (v, hour) in reads {
                let read = history::read_series(dbs, &shared, v, (from, to - 1), hour, history::MAX_POINTS)?;
                let kept = read.hourly_before;
                let rows = read.rows.into_iter().filter(|r| r.start >= from && r.start < to);
                out.insert((v, hour), (rows.collect::<Vec<_>>(), kept));
            }
            Ok(out)
        })
        .await?;
    let read = |v: i64, hour: bool| rows.get(&(v, hour)).map_or(&[][..], |r| r.0.as_slice());
    let of = |how: How, meter: bool| -> Option<Figure> {
        match how {
            How::Power(v) => by_power(read(v, false), &tz, meter),
            How::QuietHours(v) => by_quiet_hours(read(v, true), &tz, meter),
            How::OffWatts(w) | How::Constant(w) => Some(Figure { watts: w, days: 0 }),
        }
    };
    // The meter's parts added up, start by start.
    let of_meter = |w: &Way, five_only: bool| -> Option<Figure> {
        let added = summed(
            |v| {
                let r = read(v, w.hour);
                // For its days, the 5-minute rows only (the hourly rows
                // before stand for those not kept).
                let kept = rows
                    .get(&(v, false))
                    .and_then(|r| r.1)
                    .filter(|_| five_only && !w.hour);
                let at = kept.map_or(0, |k| r.partition_point(|x| x.start < k));
                &r[at..]
            },
            &w.values,
        );
        if w.hour {
            by_quiet_hours(&added, &tz, true)
        } else {
            by_power(&added, &tz, true)
        }
    };
    let meter = meter
        .into_iter()
        .find_map(|w| of_meter(&w, false).map(|f| (f, w)));
    let figures: Vec<(Part, Figure)> = parts
        .into_iter()
        .filter_map(|x| of(x.how, false).map(|f| (x, f)))
        .collect();
    // The days of rows of its own kind a measured figure rests on.
    let own_days = |how: How, f: &Figure, meter: bool| match how {
        How::Power(v) => {
            let kept = rows.get(&(v, false)).and_then(|r| r.1);
            let five: Vec<StatRow> = read(v, false)
                .iter()
                .filter(|r| kept.is_none_or(|k| r.start >= k))
                .copied()
                .collect();
            by_power(&five, &tz, meter).map_or(0, |x| x.days)
        }
        How::QuietHours(_) => f.days,
        How::OffWatts(_) | How::Constant(_) => 0,
    };
    let basis = match &meter {
        Some((f, w)) => Basis {
            source: "meter",
            method: Some(w.how().word()),
            days: if w.hour {
                f.days
            } else {
                of_meter(w, true).map_or(0, |x| x.days)
            },
        },
        None => Basis {
            source: "parts",
            method: None,
            days: figures
                .iter()
                .filter(|(x, _)| !x.how.estimated())
                .map(|(x, f)| own_days(x.how, f, false))
                .min()
                .unwrap_or(0),
        },
    };
    let price = mean_price(core, &p.home, &tz, price, prices, (from, to), now).await?;
    Ok((
        answer(meter.map(|(f, w)| (f, w.how())), &figures, (from, to), price),
        basis,
    ))
}

fn answer(
    meter: Option<(Figure, How)>,
    figures: &[(Part, Figure)],
    (from, to): (i64, i64),
    price: Option<(f64, String)>,
) -> Json {
    let shown = |f: &Figure| round(f.watts, 1) > 0.0;
    // In a room given to someone else: counted, not named.
    let hidden: Vec<&(Part, Figure)> = figures.iter().filter(|(x, f)| !x.named && shown(f)).collect();
    let mut named: Vec<&(Part, Figure)> = figures.iter().filter(|(x, f)| x.named && shown(f)).collect();
    named.sort_by(|a, b| {
        b.1.watts
            .total_cmp(&a.1.watts)
            .then_with(|| (&a.0.device, &a.0.part).cmp(&(&b.0.device, &b.0.part)))
    });
    named.truncate(MAX_NAMED);
    let listed: Vec<Json> = named
        .iter()
        .map(|(x, f)| {
            json!({ "device": x.device, "part": x.part, "watts": round(f.watts, 1),
                    "estimated": x.how.estimated(), "how": x.how.word() })
        })
        .collect();
    let mut v = match meter {
        Some((f, how)) => {
            let watts = round(f.watts, 1);
            let explained: f64 = named.iter().chain(&hidden).map(|(_, f)| round(f.watts, 1)).sum();
            json!({
                "watts": watts, "source": "meter", "method": how.word(),
                "measured_watts": watts, "estimated_watts": 0.0, "days": f.days,
                "rest_watts": round(watts - explained, 1),
            })
        }
        None => {
            let (mut measured, mut estimated, mut days) = (0.0, 0.0, 0);
            for (x, f) in figures {
                if x.how.estimated() {
                    estimated += f.watts;
                } else {
                    measured += f.watts;
                    days = days.max(f.days);
                }
            }
            let watts = if figures.is_empty() {
                Json::Null
            } else {
                json!(round(measured + estimated, 1))
            };
            json!({
                "watts": watts, "source": "parts",
                "measured_watts": round(measured, 1), "estimated_watts": round(estimated, 1), "days": days,
            })
        }
    };
    v["from"] = json!(format_rfc3339(from));
    v["to"] = json!(format_rfc3339(to));
    v["parts"] = json!(listed);
    v["hidden_parts"] = json!(hidden.len());
    let year_wh = v["watts"].as_f64().map(|w| round(w * YEAR_HOURS, 0));
    if let Some(y) = year_wh {
        v["year_wh"] = json!(y);
    }
    if let Some((p, currency)) = price {
        v["currency"] = json!(currency);
        v["price"] = json!(round(p, 4));
        if let Some(y) = year_wh {
            v["year_cost"] = json!(round(y / 1000.0 * p, 2));
        }
    }
    v
}

/// The price per kWh the figure is valued at, in the home's currency: the
/// mean over the window's hours of the price the home's tariffs give each
/// hour, as `GET /energy` prices it (tariffs.rs: a fixed price, a
/// time-of-use band, a device's hourly price through its formula, at its
/// fallback without one; a device in another currency than the home's is
/// not used). None without tariffs, or with no hour priced.
pub(super) async fn mean_price(
    core: &Arc<Core>,
    home: &str,
    tz: &TimeZone,
    pricing: Option<super::tariffs::Pricing>,
    devices: Vec<PriceDevice>,
    (from, to): (i64, i64),
    now: i64,
) -> Result<Option<(f64, String)>, ApiError> {
    let Some(pr) = priced(core, home, tz, pricing, devices, (from, to), now).await? else {
        return Ok(None);
    };
    let (mut sum, mut n) = (0.0, 0u32);
    let mut hour = super::first_hour(from);
    while hour < to {
        if let Some((x, _)) = pr.at(hour) {
            sum += x;
            n += 1;
        }
        hour += HOUR;
    }
    Ok((n > 0).then(|| (sum / f64::from(n), pr.currency.clone())))
}

/// The home's tariffs (`pricing`) made ready to price each hour of `from`
/// to `to` as `GET /energy` prices it: the hourly prices of the devices
/// their device prices name in the home's currency (one in another is not
/// used, and its hours take the fallback), the public holidays around
/// them. None without tariffs. Always on's year and the power-down hour's
/// result (energy/power_down.rs) are valued by it.
pub(super) async fn priced(
    core: &Arc<Core>,
    home: &str,
    tz: &TimeZone,
    pricing: Option<super::tariffs::Pricing>,
    devices: Vec<PriceDevice>,
    (from, to): (i64, i64),
    now: i64,
) -> Result<Option<super::tariffs::Pricing>, ApiError> {
    let Some(mut pr) = pricing else {
        return Ok(None);
    };
    let days: Vec<i64> = (tz.local_day(from) - 1..=tz.local_day(to - 1)).collect();
    for id in pr.devices_named(&days) {
        match devices.iter().find(|d| d.device == id) {
            Some(d) if d.currency.eq_ignore_ascii_case(&pr.currency) => {
                let hourly = hourly_prices(core, d.clone(), (from, to), now).await?;
                pr.set_device(id, Some(hourly));
            }
            _ => pr.set_device(id, None),
        }
    }
    if pr.needs_holidays(&days)
        && let (Some(a), Some(b)) = (days.first().copied(), days.last().copied())
    {
        pr.set_holidays(super::tariffs::holidays_of(core, home, &tz.name, a - 1, b + 1));
    }
    Ok(Some(pr))
}

/// A price device's prices of the window's hours, as `/energy` reads them:
/// each hour's mean price now, else the price it published ahead for the
/// hour, else, for a source that reports its price when it changes, its
/// price before; the rows stored and what is not written yet together.
pub(super) async fn hourly_prices(
    core: &Arc<Core>,
    d: PriceDevice,
    (from, to): (i64, i64),
    now: i64,
) -> Result<Hourly, ApiError> {
    let shared = core.history.clone();
    let source = d.clone();
    type Read = (Vec<PriceRow>, Vec<(i64, i64, f64)>);
    let (rows, ahead_newer): Read = core
        .db
        .call(move |dbs| {
            // From the hours ahead of the window on, which may have published
            // prices for its first hours; for a source that reports its price
            // when it changes, from its newest hour before.
            let first = from - AHEAD * HOUR;
            let mut rows = Vec::new();
            if !source.feed {
                rows.extend(super::newest_before(&dbs.stats, source.now, first)?);
            }
            let read = history::read_series(
                dbs,
                &shared,
                source.now,
                (first, to - 1),
                true,
                history::MAX_POINTS,
            )?;
            rows.extend(read.rows.into_iter().map(|r| (r.start, r.mean, r.last)));
            let h = lock(&shared);
            let mut ahead = Vec::new();
            for (k, v) in &source.ahead {
                let u = h.unwritten(*v, true);
                for r in u.ended.into_iter().chain(u.running) {
                    if let Some(x) = r.mean {
                        ahead.push((*k, r.start, x));
                    }
                }
            }
            Ok((rows, ahead))
        })
        .await?;
    let by_hour: BTreeMap<i64, (Option<f64>, Option<f64>)> = rows
        .into_iter()
        .map(|(s, mean, last)| (s, (mean, last)))
        .collect();
    let mut by: BTreeMap<i64, f64> = by_hour
        .iter()
        .filter_map(|(h, (mean, _))| mean.map(|x| (*h, x)))
        .collect();
    let need = super::unpriced(&by, from, to.min(now + 1), d.feed);
    if !need.is_empty() {
        let (ahead, runs) = (d.ahead.clone(), super::runs_of(&need));
        let rows = core
            .db
            .call(move |dbs| super::ahead_rows(&dbs.stats, &ahead, &runs))
            .await?;
        by.extend(super::published_ahead(&need, rows.into_iter().chain(ahead_newer)));
    }
    let carried = (!d.feed).then(|| {
        by_hour
            .iter()
            .filter_map(|(h, (_, last))| last.map(|x| (*h, x)))
            .collect()
    });
    Ok(Hourly { by, carried })
}
