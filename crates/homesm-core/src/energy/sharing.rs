//! Shared solar in a building (docs/contracts/api.md, "Shared solar";
//! `/installation/energy-sharing`): the building's solar and the common
//! areas' use shared among the flats by a key, each flat billed its share.
//!
//! The split is a pure function over one step's figures ([`split`]): the
//! sun to the flats by the key, never more than a flat drew, what they leave
//! to the common use and then to the grid; the common use by the same key.
//! The settings are kept in `home.db` with the moment each began to hold
//! (`energy_sharing`, the last [`MAX_KEPT`]), so a change never moves what
//! earlier steps gave. A flat's `GET /energy` gains its own shares
//! (`shared`), the common areas' answer where everything went (`sharing`),
//! for the building's administrators alone ([`add_to`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use homesm_base::time::{HOUR, format_rfc3339, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::balance::{STEP, STEPS_PER_HOUR};
use super::roles::{self, GridPart, Role};
use super::{Setup, round};
use crate::api::{ApiError, Auth, Body, Principal, R, ok};
use crate::building::Kind;
use crate::core::{Core, lock};
use crate::history;
use crate::model::{Model, Right};

/// Parts in `solar` and in `common` at most, shares at most, settings kept.
pub const MAX_SOLAR: usize = 20;
pub const MAX_COMMON: usize = 50;
pub const MAX_SHARES: usize = 50;
pub const MAX_KEPT: usize = 1000;
/// A price per kWh at most.
pub const MAX_PRICE: f64 = 100_000.0;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS energy_sharing (since INTEGER PRIMARY KEY, doc TEXT)";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRef {
    pub device: String,
    pub part: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub home: String,
    pub share: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeySetting {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shares: Option<Vec<Share>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub per_kwh: f64,
}

/// `EnergySharing`, as `home.db` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub solar: Vec<PartRef>,
    pub common: Vec<PartRef>,
    pub key: KeySetting,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solar_price: Option<Price>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common_price: Option<Price>,
    /// Ignored in a `PUT`.
    #[serde(default, skip_serializing)]
    pub since: Option<String>,
}

// ------------------------------------------------------------------ the split

/// How the sun and the common use are split.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    ByUse,
    Fixed(Vec<(String, f64)>),
    Equal,
}

/// One flat in a step: what it drew, whether it is occupied, and its share
/// of what the flats drew over the local day (the `by_use` key's common
/// use).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Flat {
    pub home: String,
    pub drawn: f64,
    pub occupied: bool,
    pub day_share: f64,
}

/// What a step gave: each flat's sun and common use, and the sun left to
/// the common use and to the grid.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Given {
    pub flats: Vec<(f64, f64)>,
    pub to_common: f64,
    pub to_grid: f64,
}

/// A step's split: the building's `sun` and `common` use among `flats` by
/// `key`, a flat never taking more sun than it drew; what the flats leave
/// goes to the common use, then to the grid.
pub fn split(key: &Key, sun: f64, common: f64, flats: &[Flat]) -> Given {
    let (sun, common) = (sun.max(0.0), common.max(0.0));
    let drawn = |f: &Flat| f.drawn.max(0.0);
    let total: f64 = flats.iter().map(drawn).sum();
    let occupied = flats.iter().filter(|f| f.occupied).count();
    let share_of = |f: &Flat| match key {
        Key::Fixed(s) => s.iter().find(|(h, _)| *h == f.home).map_or(0.0, |x| x.1),
        _ => 0.0,
    };
    let taken: Vec<f64> = flats
        .iter()
        .map(|f| {
            let want = match key {
                Key::ByUse if total > 0.0 => sun * drawn(f) / total,
                Key::ByUse => 0.0,
                Key::Fixed(_) => sun * share_of(f),
                Key::Equal if f.occupied && occupied > 0 => sun / occupied as f64,
                Key::Equal => 0.0,
            };
            want.min(drawn(f))
        })
        .collect();
    let left = (sun - taken.iter().sum::<f64>()).max(0.0);
    let to_common = left.min(common);
    let commons: Vec<f64> = flats
        .iter()
        .map(|f| match key {
            Key::ByUse => common * f.day_share,
            Key::Fixed(_) => common * share_of(f),
            Key::Equal if f.occupied && occupied > 0 => common / occupied as f64,
            Key::Equal => 0.0,
        })
        .collect();
    Given {
        flats: taken.into_iter().zip(commons).collect(),
        to_common,
        to_grid: left - to_common,
    }
}

// ------------------------------------------------------------------ the settings

fn invalid(at: &str, msg: impl Into<String>) -> ApiError {
    ApiError::invalid(at, msg)
}

/// The common areas of a building; none outside one.
pub fn common_home(m: &Model) -> Option<String> {
    if !m.building.on {
        return None;
    }
    m.building
        .homes
        .iter()
        .find(|(_, h)| h.kind == Kind::Common)
        .map(|(id, _)| id.clone())
}

impl Setting {
    fn key(&self) -> Key {
        match self.key.kind.as_str() {
            "fixed" => Key::Fixed(
                self.key
                    .shares
                    .iter()
                    .flatten()
                    .map(|s| (s.home.clone(), s.share))
                    .collect(),
            ),
            "equal" => Key::Equal,
            _ => Key::ByUse,
        }
    }
}

/// Checks a setting against the building as it is.
pub fn check(m: &Model, s: &Setting) -> Result<(), ApiError> {
    let common = common_home(m).ok_or_else(|| ApiError::not_found("building"))?;
    let setup = Setup::home(m, &common);
    let role_of = |p: &PartRef| {
        setup
            .counted()
            .iter()
            .find(|c| c.device == p.device && c.part == p.part)
            .map(|c| c.role)
    };
    if s.solar.len() > MAX_SOLAR {
        return Err(invalid("/solar", "at most 20 parts"));
    }
    if s.common.len() > MAX_COMMON {
        return Err(invalid("/common", "at most 50 parts"));
    }
    if s.solar.is_empty() && s.common.is_empty() {
        return Err(invalid("/solar", "at least one part in solar or common"));
    }
    let mut seen: Vec<&PartRef> = Vec::new();
    for (list, name) in [(&s.solar, "solar"), (&s.common, "common")] {
        for (i, p) in list.iter().enumerate() {
            let at = format!("/{name}/{i}");
            if seen.contains(&p) {
                return Err(invalid(&at, "a part listed once"));
            }
            seen.push(p);
            let fits = match role_of(p) {
                Some(Role::Solar) => name == "solar",
                Some(Role::Consumer | Role::Grid | Role::Home) => name == "common",
                _ => false,
            };
            if !fits {
                return Err(invalid(
                    &at,
                    if name == "solar" {
                        "a part of the common areas whose role is solar"
                    } else {
                        "a part of the common areas with the role consumer, grid or home"
                    },
                ));
            }
        }
    }
    // No part beside a part above it in the tree.
    let parent_of = |p: &PartRef| {
        setup
            .counted()
            .iter()
            .find(|c| c.device == p.device && c.part == p.part)
            .and_then(|c| c.parent.clone())
    };
    for (list, name) in [(&s.solar, "solar"), (&s.common, "common")] {
        for (i, p) in list.iter().enumerate() {
            let mut up = parent_of(p);
            for _ in 0..16 {
                let Some(x) = up else { break };
                let x = PartRef {
                    device: x.device,
                    part: x.part,
                };
                if s.solar.contains(&x) || s.common.contains(&x) {
                    return Err(invalid(
                        &format!("/{name}/{i}"),
                        "a part listed beside a part above it in the tree",
                    ));
                }
                up = parent_of(&x);
            }
        }
    }
    match (s.key.kind.as_str(), &s.key.shares) {
        ("fixed", Some(shares)) => {
            if shares.len() > MAX_SHARES {
                return Err(invalid("/key/shares", "at most 50 shares"));
            }
            let mut homes: Vec<&str> = Vec::new();
            for (i, x) in shares.iter().enumerate() {
                let flat =
                    m.building.homes.contains_key(&x.home) && m.building.kind(&x.home) == Kind::Residence;
                if !flat || homes.contains(&x.home.as_str()) {
                    return Err(invalid(
                        &format!("/key/shares/{i}/home"),
                        "a flat of the building, once",
                    ));
                }
                if !(0.0..=1.0).contains(&x.share) {
                    return Err(invalid(&format!("/key/shares/{i}/share"), "0 to 1"));
                }
                homes.push(&x.home);
            }
            let sum: f64 = shares.iter().map(|x| x.share).sum();
            if sum > 1.0 + 1e-9 {
                return Err(invalid(
                    "/key/shares",
                    format!("the shares add up to {}, more than 1", round(sum, 4)),
                ));
            }
        }
        ("fixed", None) => return Err(invalid("/key/shares", "fixed needs shares")),
        ("by_use" | "equal", None) => {}
        ("by_use" | "equal", Some(_)) => return Err(invalid("/key/shares", "shares only with fixed")),
        _ => return Err(invalid("/key/kind", "by_use, fixed or equal")),
    }
    let currency = m.tariffs.of(&common).map(|t| t.0.currency.clone());
    for (p, at) in [
        (&s.solar_price, "/solar_price"),
        (&s.common_price, "/common_price"),
    ] {
        if let Some(p) = p {
            if !(p.per_kwh.is_finite() && (0.0..=MAX_PRICE).contains(&p.per_kwh)) {
                return Err(invalid(&format!("{at}/per_kwh"), "0 to 100000"));
            }
            if currency.is_none() {
                return Err(invalid(at, "the common areas have no currency"));
            }
        }
    }
    Ok(())
}

/// The settings with their moments, oldest first: `None` while off.
pub fn history_of(home: &rusqlite::Connection) -> Result<Vec<(i64, Option<Setting>)>, String> {
    home.execute_batch(TABLE).map_err(|e| e.to_string())?;
    let mut st = home
        .prepare_cached("SELECT since, doc FROM energy_sharing ORDER BY since")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|(t, d)| (t, d.and_then(|d| serde_json::from_str(&d).ok())))
        .collect();
    Ok(rows)
}

/// Whether solar is shared now: the setting in force is one (none: off).
pub fn current(home: &rusqlite::Connection) -> Result<bool, String> {
    Ok(history_of(home)?.last().is_some_and(|(_, s)| s.is_some()))
}

/// Keeps a setting (none: off) from `since`, the last [`MAX_KEPT`].
fn put(home: &rusqlite::Connection, since: i64, s: Option<&Setting>) -> Result<(), String> {
    home.execute_batch(TABLE).map_err(|e| e.to_string())?;
    let doc = s.map(|x| serde_json::to_string(x).unwrap_or_default());
    home.execute(
        "INSERT OR REPLACE INTO energy_sharing (since, doc) VALUES (?1, ?2)",
        rusqlite::params![since, doc],
    )
    .map_err(|e| e.to_string())?;
    home.execute(
        "DELETE FROM energy_sharing WHERE since NOT IN (SELECT since FROM energy_sharing ORDER BY since DESC LIMIT ?1)",
        [MAX_KEPT as i64],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn allowed(p: &Principal) -> Result<(), ApiError> {
    if !p.building {
        return Err(ApiError::not_found("building"));
    }
    if p.installation < Right::Configure {
        return Err(crate::building::installation_only());
    }
    Ok(())
}

async fn get_sharing(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    allowed(&p)?;
    let list = core.db.call(|dbs| history_of(&dbs.home)).await?;
    ok(match list.last() {
        Some((since, Some(s))) => {
            let mut v = serde_json::to_value(s).unwrap_or(Json::Null);
            v["since"] = json!(format_rfc3339(*since));
            v
        }
        _ => Json::Null,
    })
}

async fn put_sharing(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Json>) -> R {
    allowed(&p)?;
    let s: Option<Setting> = if b.is_null() {
        None
    } else {
        Some(serde_json::from_value(b).map_err(|e| ApiError::invalid("", e.to_string()))?)
    };
    if let Some(s) = &s {
        check(&lock(&core.model), s)?;
    }
    let since = now_ms();
    let (s2, c2, by) = (s.clone(), core.clone(), p.person.clone());
    core.db
        .call(move |dbs| save(&c2, dbs, s2.as_ref(), Some(&by), since))
        .await?;
    ok(match s {
        Some(s) => {
            let mut v = serde_json::to_value(&s).unwrap_or(Json::Null);
            v["since"] = json!(format_rfc3339(since));
            v
        }
        None => Json::Null,
    })
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/installation/energy-sharing", get(get_sharing).put(put_sharing))
}

// ------------------------------------------------------------------ the shares, step by step

/// What the building's sharing gave over a day (or a period): the key or
/// keys it held by, where the sun went, the common use, and each flat's
/// sun and common use with their costs (`[solar_wh, solar_cost,
/// common_wh, common_cost]`). A flat's day document keeps its own flat
/// alone, the common areas' every flat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sums {
    pub kinds: Vec<String>,
    pub solar_wh: f64,
    pub to_common: f64,
    pub to_grid: f64,
    pub common_wh: f64,
    pub flats: BTreeMap<String, [f64; 4]>,
}

impl Sums {
    /// Another day's added.
    pub fn add(&mut self, o: &Sums) {
        for k in &o.kinds {
            if !self.kinds.contains(k) {
                self.kinds.push(k.clone());
            }
        }
        self.solar_wh += o.solar_wh;
        self.to_common += o.to_common;
        self.to_grid += o.to_grid;
        self.common_wh += o.common_wh;
        for (h, f) in &o.flats {
            let e = self.flats.entry(h.clone()).or_insert([0.0; 4]);
            for (a, b) in e.iter_mut().zip(f) {
                *a += b;
            }
        }
    }

    /// What `home`'s own day document keeps: the common areas everything,
    /// a flat its own figures alone.
    pub fn for_home(&self, home: &str, common: bool) -> Sums {
        if common {
            return self.clone();
        }
        Sums {
            kinds: self.kinds.clone(),
            flats: self
                .flats
                .get(home)
                .map(|f| BTreeMap::from([(home.to_owned(), *f)]))
                .unwrap_or_default(),
            ..Sums::default()
        }
    }
}

/// A flat's sun from the building, for its balance: each hour's (Wh, and
/// the solar price per kWh) and each 5-minute step's where the hour was
/// split by step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shares {
    pub hours: BTreeMap<i64, (f64, f64)>,
    pub steps: BTreeMap<i64, f64>,
}

impl Shares {
    /// The sun the flat took in the hour at `hour`, and its price per kWh.
    pub fn hour(&self, hour: i64) -> (f64, f64) {
        self.hours.get(&hour).copied().unwrap_or((0.0, 0.0))
    }
}

/// A value's rows from `a` to `b`, hourly or 5-minute, with what waits in
/// the history: `start → (sum)`.
fn rows(
    dbs: &crate::db::Dbs,
    shared: &std::sync::Mutex<history::History>,
    v: i64,
    (a, b): (i64, i64),
    hour: bool,
) -> Result<BTreeMap<i64, f64>, String> {
    let mut out = BTreeMap::new();
    for r in history::read_stats(dbs, v, a, b - 1, hour, history::MAX_POINTS)?.rows {
        out.insert(r.start, r.sum.unwrap_or(0.0));
    }
    let u = crate::core::lock(shared).unwritten(v, hour);
    for r in u.ended.iter().chain(u.running.as_ref()) {
        if r.start >= a && r.start < b {
            out.insert(r.start, r.sum.unwrap_or(0.0));
        }
    }
    Ok(out)
}

/// A meter's energy into it and out of it, by hour and by 5-minute step.
#[derive(Debug, Clone, Default)]
struct Meter {
    hours: [BTreeMap<i64, f64>; 2],
    fives: BTreeMap<i64, (f64, f64)>,
}

impl Meter {
    fn read(
        dbs: &crate::db::Dbs,
        shared: &std::sync::Mutex<history::History>,
        values: [Option<i64>; 2],
        span: (i64, i64),
        kept: i64,
    ) -> Result<Meter, String> {
        let mut m = Meter::default();
        for (way, v) in values.iter().enumerate() {
            let Some(v) = *v else { continue };
            if let Some(h) = m.hours.get_mut(way) {
                *h = rows(dbs, shared, v, span, true)?;
            }
            for (t, x) in rows(dbs, shared, v, (span.0.max(kept), span.1), false)? {
                let e = m.fives.entry(t).or_insert((0.0, 0.0));
                if way == 0 {
                    e.0 = x;
                } else {
                    e.1 = x;
                }
            }
        }
        Ok(m)
    }

    fn at(&self, way: usize, hour: i64) -> f64 {
        self.hours
            .get(way)
            .and_then(|m| m.get(&hour))
            .copied()
            .unwrap_or(0.0)
    }

    /// Whether its 5-minute rows hold the hour: none needed with no energy.
    fn stepped(&self, hour: i64) -> bool {
        (self.at(0, hour) == 0.0 && self.at(1, hour) == 0.0)
            || self.fives.range(hour..hour + HOUR).next().is_some()
    }

    fn step(&self, t: i64) -> (f64, f64) {
        self.fives.get(&t).copied().unwrap_or((0.0, 0.0))
    }
}

/// A flat's grid drawn in the hour, netted across its grid parts as its own
/// answer nets them (`roles::grid_hour`, by 5-minute step where those rows
/// are read), and in each step of the hour where `by_step`.
fn drawn_of(grid: &[Meter], apart: bool, hour: i64, by_step: bool) -> (f64, Vec<f64>) {
    let parts: Vec<GridPart> = grid
        .iter()
        .map(|m| {
            let (d, r) = (m.at(0, hour), m.at(1, hour));
            GridPart {
                drawn: d,
                returned: r,
                steps: (!m.fives.is_empty())
                    .then(|| roles::steps_of(hour, d, r, &m.fives))
                    .flatten(),
            }
        })
        .collect();
    let whole = roles::grid_hour(&parts, apart).0;
    if !by_step {
        return (whole, Vec::new());
    }
    let with_energy: Vec<&Meter> = grid
        .iter()
        .filter(|m| m.at(0, hour) != 0.0 || m.at(1, hour) != 0.0)
        .collect();
    let netted = !apart && with_energy.len() > 1;
    let steps = (0..STEPS_PER_HOUR as i64)
        .map(|i| {
            let t = hour + i * STEP;
            let parts: Vec<GridPart> = with_energy
                .iter()
                .map(|m| {
                    let (d, r) = m.step(t);
                    if netted {
                        GridPart {
                            drawn: m.at(0, hour),
                            returned: m.at(1, hour),
                            steps: Some(BTreeMap::from([(t, (d, r))])),
                        }
                    } else {
                        GridPart {
                            drawn: d,
                            returned: r,
                            steps: None,
                        }
                    }
                })
                .collect();
            roles::grid_hour(&parts, apart).0
        })
        .collect();
    (whole, steps)
}

/// The building's shares from `from` to `end`, by the local days `days`
/// (their midnights), on the database thread, at `now`: each day's [`Sums`]
/// (none for a day `skip` takes, or while sharing did not hold), and the
/// sun `home` took for its balance. Each hour is split by 5-minute step
/// where every part with energy in it has its 5-minute rows, else whole;
/// each flat's draw netted as its own answer nets it; the setting in force
/// at each step's hour.
pub(crate) fn shares_on(
    core: &Core,
    dbs: &crate::db::Dbs,
    home: &str,
    days: &[i64],
    (from, end): (i64, i64),
    now: i64,
    skip: &dyn Fn(usize) -> bool,
) -> Result<(Shares, Vec<Option<Sums>>), String> {
    let mut per_day: Vec<Option<Sums>> = vec![None; days.len()];
    let mut shares = Shares::default();
    let list = history_of(&dbs.home)?;
    if list.iter().all(|(_, s)| s.is_none()) || days.is_empty() {
        return Ok((shares, per_day));
    }
    type Flats = Vec<(String, Vec<[Option<i64>; 2]>, bool)>;
    type Values = Vec<(String, String, Option<i64>, Option<i64>)>;
    let (common, flats, tz): (Values, Flats, _) = {
        let m = lock(&core.model);
        let Some(common) = common_home(&m) else {
            return Ok((shares, per_day));
        };
        let tz = m.tz_of(&common).clone();
        let values = Setup::home(&m, &common)
            .counted()
            .iter()
            .map(|c| (c.device.clone(), c.part.clone(), c.value, c.out))
            .collect();
        let flats = m
            .building
            .homes
            .iter()
            .filter(|(_, h)| h.kind == Kind::Residence)
            .take(MAX_SHARES * 4)
            .map(|(id, _)| {
                let grid: Vec<[Option<i64>; 2]> = Setup::home(&m, id)
                    .counted()
                    .iter()
                    .filter(|c| c.role == Role::Grid)
                    .map(|c| [c.value, c.out])
                    .collect();
                (id.clone(), grid, m.building.occupied(id))
            })
            .collect();
        (values, flats, tz)
    };
    let shared = &core.history;
    let kept = crate::history::five_min_kept_from(now) + HOUR;
    let span = (from - from.rem_euclid(HOUR), end);
    // Each flat's grid meters, and whether it nets them apart.
    let mut meters: Vec<(Vec<Meter>, bool)> = Vec::with_capacity(flats.len());
    for (id, grid, _) in &flats {
        let apart = super::roles_api::phases_apart(&dbs.home, id)?;
        let mut list = Vec::with_capacity(grid.len());
        for v in grid {
            list.push(Meter::read(dbs, shared, *v, span, kept)?);
        }
        meters.push((list, apart));
    }
    let read_parts = |parts: &[PartRef], out: bool| -> Result<Vec<Meter>, String> {
        let mut list = Vec::new();
        for p in parts {
            if let Some(c) = common.iter().find(|c| c.0 == p.device && c.1 == p.part) {
                // The sun out of a solar part, the common use into a part.
                let values = if out { [None, c.3] } else { [c.2, None] };
                list.push(Meter::read(dbs, shared, values, span, kept)?);
            }
        }
        Ok(list)
    };
    let in_day = |hour: i64| days.partition_point(|d| *d <= hour).checked_sub(1);
    // Each flat's draw over each local day, for `by_use`'s common use.
    let mut day_drawn: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
    let mut cache: Option<(i64, Vec<Meter>, Vec<Meter>)> = None;
    let mut hour = span.0;
    while hour < end {
        let Some(i) = in_day(hour) else {
            hour += HOUR;
            continue;
        };
        if skip(i) {
            hour += HOUR;
            continue;
        }
        let at = list.partition_point(|(t, _)| *t <= hour);
        let Some((since, Some(s))) = at.checked_sub(1).and_then(|k| list.get(k)) else {
            hour += HOUR;
            continue;
        };
        if cache.as_ref().is_none_or(|c| c.0 != *since) {
            cache = Some((*since, read_parts(&s.solar, true)?, read_parts(&s.common, false)?));
        }
        let Some((_, sun_m, common_m)) = cache.as_ref() else {
            break;
        };
        // By step where every part with energy in the hour has its rows.
        let by_step = sun_m.iter().chain(common_m).all(|m| m.stepped(hour))
            && meters.iter().all(|(g, _)| g.iter().all(|m| m.stepped(hour)))
            && hour >= kept;
        let sum = |l: &[Meter], way: usize| l.iter().map(|m| m.at(way, hour)).sum::<f64>();
        let (sun_h, common_h) = (sum(sun_m, 1), sum(common_m, 0));
        let drawn: Vec<(f64, Vec<f64>)> = meters
            .iter()
            .map(|(g, apart)| drawn_of(g, *apart, hour, by_step))
            .collect();
        let day = tz.local_day(hour);
        let totals = day_drawn.entry(day).or_insert_with(|| {
            // The day's draw of each flat, worked out once a day.
            let mut t = vec![0.0; flats.len()];
            let mut h = days.get(i).copied().unwrap_or(hour);
            let stop = days.get(i + 1).copied().unwrap_or(end);
            while h < stop {
                for (k, (g, apart)) in meters.iter().enumerate() {
                    if let Some(x) = t.get_mut(k) {
                        *x += drawn_of(g, *apart, h, false).0;
                    }
                }
                h += HOUR;
            }
            t
        });
        let day_total: f64 = totals.iter().sum();
        let flat_at = |k: usize, d: f64| Flat {
            home: flats[k].0.clone(),
            drawn: d,
            occupied: flats[k].2,
            day_share: if day_total > 0.0 {
                totals.get(k).copied().unwrap_or(0.0) / day_total
            } else {
                0.0
            },
        };
        // The hour's steps, or the hour as one.
        let mut given: Vec<(f64, f64)> = vec![(0.0, 0.0); flats.len()];
        let (mut to_common, mut to_grid) = (0.0, 0.0);
        let steps = if by_step { STEPS_PER_HOUR } else { 1 };
        let me = flats.iter().position(|f| f.0 == home);
        for k in 0..steps {
            let t = hour + k as i64 * STEP;
            let (sun, common_use, fl): (f64, f64, Vec<Flat>) = if by_step {
                (
                    sun_m.iter().map(|m| m.step(t).1).sum(),
                    common_m.iter().map(|m| m.step(t).0).sum(),
                    drawn
                        .iter()
                        .enumerate()
                        .map(|(f, d)| flat_at(f, d.1.get(k).copied().unwrap_or(0.0)))
                        .collect(),
                )
            } else {
                (
                    sun_h,
                    common_h,
                    drawn.iter().enumerate().map(|(f, d)| flat_at(f, d.0)).collect(),
                )
            };
            let g = split(&s.key(), sun, common_use, &fl);
            to_common += g.to_common;
            to_grid += g.to_grid;
            for (x, y) in given.iter_mut().zip(&g.flats) {
                x.0 += y.0;
                x.1 += y.1;
            }
            if by_step
                && let Some(me) = me
                && let Some(y) = g.flats.get(me)
                && y.0 > 0.0
            {
                shares.steps.insert(t, y.0);
            }
        }
        let (sp, cp) = (
            s.solar_price.map_or(0.0, |p| p.per_kwh),
            s.common_price.map_or(0.0, |p| p.per_kwh),
        );
        if let Some(me) = me
            && let Some(y) = given.get(me)
            && y.0 > 0.0
        {
            shares.hours.insert(hour, (y.0, sp));
        }
        let d = per_day.get_mut(i).and_then(|x| {
            if x.is_none() {
                *x = Some(Sums::default());
            }
            x.as_mut()
        });
        if let Some(d) = d {
            if !d.kinds.contains(&s.key.kind) {
                d.kinds.push(s.key.kind.clone());
            }
            d.solar_wh += sun_h.max(0.0);
            d.common_wh += common_h.max(0.0);
            d.to_common += to_common;
            d.to_grid += to_grid;
            for (f, (taken, common)) in flats.iter().zip(&given) {
                if *taken <= 0.0 && *common <= 0.0 {
                    continue;
                }
                let e = d.flats.entry(f.0.clone()).or_insert([0.0; 4]);
                e[0] += taken;
                e[1] += taken / 1000.0 * sp;
                e[2] += common;
                e[3] += common / 1000.0 * cp;
            }
        }
        hour += HOUR;
    }
    Ok((shares, per_day))
}

fn key_name(kinds: &[String]) -> String {
    match kinds {
        [one] => one.clone(),
        _ => "mixed".to_owned(),
    }
}

/// Puts the building's sharing of the period (`total`, the days' sums) into
/// `p`'s answer `v`: a flat's own shares (`shared`, and its net total), or,
/// for the common areas, where everything went (`sharing`) to the
/// building's administrators. Nothing outside a building, for one device,
/// or without the home's figures.
pub(crate) async fn add_to(
    core: &Arc<Core>,
    p: &Principal,
    v: &mut Json,
    total: Option<&Sums>,
    (b, one_device): (i64, bool),
) -> Result<(), ApiError> {
    let Some(sums) = total else { return Ok(()) };
    if one_device || !p.building {
        return Ok(());
    }
    let (common, common_currency) = {
        let m = lock(&core.model);
        let Some(common) = common_home(&m) else {
            return Ok(());
        };
        let cur = m.tariffs.of(&common).map(|t| t.0.currency.clone());
        (common, cur)
    };
    let is_common = p.home == common;
    if is_common && p.installation < Right::Configure {
        return Ok(());
    }
    let key = key_name(&sums.kinds);
    if is_common {
        let flats: Vec<Json> = sums
            .flats
            .iter()
            .take(MAX_SHARES)
            .map(|(home, f)| {
                let mut x = json!({ "home": home, "solar_wh": round(f[0], 1), "common_wh": round(f[2], 1) });
                if common_currency.is_some() {
                    x["solar_cost"] = json!(round(f[1], 4));
                    x["common_cost"] = json!(round(f[3], 4));
                }
                x
            })
            .collect();
        let to_flats: f64 = sums.flats.values().map(|f| f[0]).sum();
        let shared_common: f64 = sums.flats.values().map(|f| f[2]).sum();
        v["sharing"] = json!({
            "key": key,
            "solar_wh": round(sums.solar_wh, 1),
            "to_flats_wh": round(to_flats, 1),
            "to_common_wh": round(sums.to_common, 1),
            "to_grid_wh": round(sums.to_grid, 1),
            "common_wh": round(sums.common_wh, 1),
            "common_shared_wh": round(shared_common, 1),
            "flats": flats,
        });
        return Ok(());
    }
    // A flat's shares go with its home figures.
    if v.get("home").is_none() {
        return Ok(());
    }
    let f = sums.flats.get(&p.home).copied().unwrap_or([0.0; 4]);
    let mut shared = json!({
        "solar_wh": round(f[0], 1),
        "common_wh": round(f[2], 1),
        "key": { "kind": key },
    });
    let same_currency = v.get("currency").and_then(Json::as_str) == common_currency.as_deref();
    if same_currency && common_currency.is_some() {
        shared["solar_cost"] = json!(round(f[1], 4));
        shared["common_cost"] = json!(round(f[3], 4));
        if let Some(c) = v.get("cost").and_then(Json::as_f64) {
            v["cost"] = json!(round(c + f[1] + f[3], 4));
        }
    }
    if key == "fixed" {
        let list = core.db.call(|dbs| history_of(&dbs.home)).await?;
        let share = list
            .iter()
            .rev()
            .find_map(|(t, s)| (*t < b).then_some(s.as_ref()).flatten())
            .and_then(|s| s.key.shares.as_ref())
            .and_then(|l| l.iter().find(|x| x.home == p.home))
            .map_or(0.0, |x| x.share);
        shared["key"]["share"] = json!(share);
    }
    v["shared"] = shared;
    Ok(())
}

// ------------------------------------------------------------------ the record and the core's own changes

/// The setting now, as the record of changes keeps its versions; none
/// while sharing is off.
pub fn snap(home: &rusqlite::Connection) -> Option<Json> {
    let list = history_of(home).ok()?;
    let (_, s) = list.last()?;
    serde_json::to_value(s.as_ref()?).ok()
}

/// Saves a setting (none: off) from now, records it as
/// `energy_sharing.changed` of the common areas (by `by`, none for the
/// core's own), and makes every home's days of the building again from
/// that day, on the database thread.
fn save(
    core: &Core,
    dbs: &crate::db::Dbs,
    s: Option<&Setting>,
    by: Option<&str>,
    since: i64,
) -> Result<(), String> {
    let (common, homes, tz) = {
        let m = lock(&core.model);
        let Some(common) = common_home(&m) else {
            return Ok(());
        };
        let tz = m.tz_of(&common).clone();
        (common, m.building.homes.keys().cloned().collect::<Vec<_>>(), tz)
    };
    let before = snap(&dbs.home);
    put(&dbs.home, since, s)?;
    crate::changes::record(&dbs.home, by, "energy_sharing.changed", &common, before)?;
    let day = tz.local_day(since);
    for h in homes {
        super::days::redo_from(dbs, &h, day)?;
    }
    // Every flat's figures read the shares: worked out again, and a reading
    // of any home of the building touches them all (energy/device.rs).
    super::device::sharing_changed(core, s.is_some());
    Ok(())
}

/// The setting as the building now allows it: parts no longer of the common
/// areas or with no role that fits leave it, and the shares of homes that
/// are no flats; none when no part is left. Unchanged: none.
pub fn tidied(m: &Model, s: &Setting) -> Option<Option<Setting>> {
    let common = common_home(m)?;
    let setup = Setup::home(m, &common);
    let role_of = |p: &PartRef| {
        setup
            .counted()
            .iter()
            .find(|c| c.device == p.device && c.part == p.part)
            .map(|c| c.role)
    };
    let mut t = s.clone();
    t.solar.retain(|p| role_of(p) == Some(Role::Solar));
    t.common
        .retain(|p| matches!(role_of(p), Some(Role::Consumer | Role::Grid | Role::Home)));
    if let Some(shares) = t.key.shares.as_mut() {
        shares.retain(|x| {
            m.building.homes.contains_key(&x.home) && m.building.kind(&x.home) == Kind::Residence
        });
    }
    if t == *s {
        return None;
    }
    Some((!t.solar.is_empty() || !t.common.is_empty()).then_some(t))
}

/// The core's own change of the setting when a part left the common areas
/// or a flat was removed or changed kind (with no person).
pub(crate) async fn tidy(core: &Arc<Core>) {
    let c = core.clone();
    let r = core
        .db
        .call(move |dbs| {
            let Some((_, Some(s))) = history_of(&dbs.home)?.pop() else {
                return Ok(());
            };
            let t = tidied(&lock(&c.model), &s);
            match t {
                Some(t) => save(&c, dbs, t.as_ref(), None, now_ms()),
                None => Ok(()),
            }
        })
        .await;
    if let Err(e) = r {
        tracing::warn!("energy: the building's shared solar was not tidied: {e}");
    }
}

#[cfg(test)]
#[path = "sharing_tests.rs"]
mod tests;
