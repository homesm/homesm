//! The power hunt (docs/contracts/api.md, "The power hunt"; architecture.md,
//! "Energy"): a week's mission of a home's children against what the home
//! draws all the time.
//!
//! An administrator or one of the home's parents starts it. Its number is
//! the always-on figure as the starter gets it at the start, taken through
//! [`always_on`] alone; its cards are the parts of that figure that switch,
//! fixed then, without the kinds a home needs on and the mission's keep-on
//! list. While it runs, the number now is the number less the standby of
//! each measured card switched off now, worked out when asked from the
//! values in memory. It ends at the end of its 7th local day, on the
//! deadlines' timer ([`next_due`], [`due`]), or earlier by a parent; its
//! result is the always-on figure of its own 7 days. The team's numbers
//! are everyone's who takes part; a card follows its reader's rights, and
//! who took part is named only to those who may lead. Never a figure of one
//! person.
//!
//! One document per home with a format number in `home.db`
//! (`energy_hunt`), held in memory from the start, kept after the mission
//! ends until the next starts; a backup carries it, a home's package does
//! not, and it goes with its home. Not in the record of changes: a mission
//! is no setting to undo.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use homesm_base::time::{HOUR, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_protocol as proto;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, Principal, R, created, ok};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// The format of the stored document.
pub const FORMAT: i64 = 1;
/// The days of the home's time zone a mission runs.
pub const DAYS: i64 = 7;
/// Cards of a mission, the largest standby first.
pub const MAX_CARDS: usize = 12;
/// Devices a start offers: the cards and those its keep-on list keeps out.
pub const MAX_OFFERED: usize = 24;
/// Devices on a keep-on list.
pub const MAX_KEEP_ON: usize = 50;
/// People who take part in one mission.
pub const MAX_JOINED: usize = 50;
/// Show a grown-up posts at most once in this long a mission.
pub const SHOW_EVERY: i64 = HOUR;
/// What a phone draws charging, for "like 9 phones charging all day long".
pub const PHONE_WATTS: f64 = 9.0;
/// The stars a mission may give each child, and the watts saved a star.
pub const MAX_STARS: u8 = 10;
pub const WATTS_A_STAR: f64 = 5.0;
/// The hours of a year, as always on counts its year.
pub const YEAR_HOURS: f64 = 8_760.0;
/// How long the Home chat waits for a message of Show a grown-up.
const STORE_WITHIN: i64 = 10_000;
/// How long after an end on the timer that could not be kept it is tried
/// again.
pub const RETRY_END: i64 = 60_000;

/// The kinds a home needs on, never offered, of the device or of its part:
/// one list, which calibration shares (keep_on.rs).
pub use super::keep_on::NEVER;

// ------------------------------------------------------------------ always on

/// What the hunt reads of the always-on figure (`EnergyAlwaysOn`): its
/// answer as the API gives it, read by name.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct AlwaysOn {
    pub watts: Option<f64>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub measured_watts: f64,
    #[serde(default)]
    pub estimated_watts: f64,
    #[serde(default)]
    pub year_wh: Option<f64>,
    #[serde(default)]
    pub year_cost: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub price: Option<f64>,
    #[serde(default)]
    pub parts: Vec<AlwaysOnPart>,
}

/// One of the always-on figure's parts.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct AlwaysOnPart {
    pub device: String,
    pub part: String,
    pub watts: f64,
    #[serde(default)]
    pub estimated: bool,
    /// `power`, `quiet_hours`, `off_watts` or `constant`.
    #[serde(default)]
    pub how: String,
}

/// The always-on figure as `p` gets it, its window ending at the start of
/// the local day that holds `at` (never after now): `GET /energy/always-on`'s
/// answer (energy/always_on.rs, `figure`) read by name, the one way the hunt
/// takes it, so that it never sums anything of its own. None while nothing
/// is known (its `watts` null) or for an answer not of its shape.
async fn always_on(core: &Arc<Core>, p: &Principal, at: i64) -> Result<Option<AlwaysOn>, ApiError> {
    #[cfg(test)]
    {
        let gate = {
            let mut m = lock(&core.model);
            m.hunt.asked.push((p.person.clone(), at));
            m.hunt.gate.clone()
        };
        if let Some(g) = gate {
            g.notified().await;
        }
    }
    let now = now_ms();
    let (v, _) = super::always_on::figure(core, p, at.min(now), now).await?;
    Ok(serde_json::from_value::<AlwaysOn>(v)
        .ok()
        .filter(|a| a.watts.is_some()))
}

// ------------------------------------------------------------------ the mission

/// An always-on figure as a mission keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Figure {
    pub watts: f64,
    pub source: String,
    pub measured_watts: f64,
    pub estimated_watts: f64,
    pub year_wh: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The price per kWh it is valued at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
}

impl Figure {
    /// The figure of an always-on answer; none while nothing is known.
    pub fn of(a: &AlwaysOn) -> Option<Figure> {
        let watts = a.watts.filter(|w| w.is_finite() && *w >= 0.0)?;
        Some(Figure {
            watts,
            source: if a.source == "meter" { "meter" } else { "parts" }.to_owned(),
            measured_watts: a.measured_watts.max(0.0),
            estimated_watts: a.estimated_watts.max(0.0),
            year_wh: a.year_wh.unwrap_or(watts * YEAR_HOURS),
            year_cost: a.year_cost.filter(|_| a.currency.is_some()),
            currency: a.currency.clone().filter(|_| a.year_cost.is_some()),
            price: a.price,
        })
    }

    /// As the API gives it (`EnergyHuntFigure`).
    fn json(&self) -> Json {
        let mut v = json!({
            "watts": round(self.watts, 1),
            "source": self.source,
            "measured_watts": round(self.measured_watts, 1),
            "estimated_watts": round(self.estimated_watts, 1),
            "phones": phones(self.watts),
            "year_wh": round(self.year_wh, 0),
        });
        if let (Some(c), Some(cur)) = (self.year_cost, &self.currency) {
            v["year_cost"] = json!(round(c, 2));
            v["currency"] = json!(cur);
        }
        v
    }
}

/// `x` to `digits` decimals, never -0.
fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    let r = (x * f).round() / f;
    if r == 0.0 { 0.0 } else { r }
}

/// Watts as phones charging all day long, rounded: 84 W is 9.
pub fn phones(watts: f64) -> i64 {
    (watts.max(0.0) / PHONE_WATTS).round() as i64
}

/// A device a start offered: one of the parts of its number that switch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub device: String,
    pub part: String,
    /// Its own always-on figure at the start, in watts.
    pub watts: f64,
    /// Its part measures its own power: switched off, its standby is gone.
    pub measured: bool,
}

/// Stars given at the end of a mission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Given {
    pub list: String,
    pub stars: u8,
    pub at: i64,
    pub by: String,
}

/// A home's mission, as `home.db` keeps it (with its format) and memory
/// holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mission {
    pub id: String,
    /// Who started it.
    pub by: String,
    pub started: i64,
    /// The end of its 7th local day.
    pub ends: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub early: bool,
    pub baseline: Figure,
    /// The devices the start offered, the largest first.
    #[serde(default)]
    pub offered: Vec<Candidate>,
    #[serde(default)]
    pub keep_on: Vec<String>,
    /// Who takes part, in the order they joined.
    #[serde(default)]
    pub joined: Vec<String>,
    /// When Show a grown-up last posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Figure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<Given>,
}

impl Mission {
    pub fn running(&self) -> bool {
        self.ended.is_none()
    }

    /// The document `home.db` keeps.
    fn doc(&self) -> String {
        let mut v = serde_json::to_value(self).unwrap_or(Json::Null);
        v["format"] = json!(FORMAT);
        v.to_string()
    }

    /// Reads a stored document; none for one that cannot be read.
    fn of(text: &str) -> Option<Mission> {
        let Ok(Json::Object(mut o)) = serde_json::from_str::<Json>(text) else {
            return None;
        };
        o.remove("format");
        serde_json::from_value(Json::Object(o)).ok()
    }

    /// The cards of the team: the devices offered that the keep-on list
    /// keeps in, the largest first, at most [`MAX_CARDS`].
    fn cards(&self) -> impl Iterator<Item = &Candidate> {
        self.offered
            .iter()
            .filter(|c| !self.keep_on.contains(&c.device))
            .take(MAX_CARDS)
    }

    /// The team's number now, and how many measured cards are switched off.
    pub fn now(&self, m: &Model) -> (f64, usize) {
        let off: Vec<&Candidate> = self
            .cards()
            .filter(|c| c.measured && is_off(m, &c.device, &c.part))
            .collect();
        let less: f64 = off.iter().map(|c| c.watts).sum();
        ((self.baseline.watts - less).max(0.0), off.len())
    }

    /// The stars suggested: one for every 5 W saved, from 1 to 10.
    fn suggested(&self) -> u8 {
        let saved = self
            .result
            .as_ref()
            .map_or(0.0, |r| self.baseline.watts - r.watts);
        (saved / WATTS_A_STAR).round().clamp(1.0, f64::from(MAX_STARS)) as u8
    }
}

/// Whether a part's switch is off now, as far as anyone knows: its device is
/// on its network and its value no longer unavailable. A plug that dropped
/// off its network is not off.
fn is_off(m: &Model, device: &str, part: &str) -> bool {
    let reached = m
        .devices
        .get(device)
        .is_some_and(|d| d.info.availability != proto::Availability::Offline);
    reached
        && m.values
            .get(&(
                device.to_owned(),
                part.to_owned(),
                "onoff".to_owned(),
                "on".to_owned(),
            ))
            .is_some_and(|v| v.quality != Quality::Unavailable && matches!(v.data, Data::Bool(false)))
}

/// The end of the 7th day of the home's time zone from the day that holds
/// `started`: a day the clocks change counts as one.
pub fn ends_of(tz: &TimeZone, started: i64) -> i64 {
    tz.at_day_time(tz.local_day(started) + DAYS, 0)
}

/// Every home's mission, the one that runs or the last.
#[derive(Default)]
pub struct Hunts {
    pub homes: BTreeMap<String, Mission>,
    /// The homes whose mission is ending now, its result being worked out;
    /// not stored.
    ending: BTreeSet<String>,
    /// The homes whose mission's stars are being given now; not stored.
    giving: BTreeSet<String>,
    /// The homes whose mission's end could not be kept, with when the timer
    /// tries it again ([`RETRY_END`]); one a home, not stored.
    retry: BTreeMap<String, i64>,
    /// In tests: who asked for the always-on figure, and for which instant.
    #[cfg(test)]
    pub asked: Vec<(String, i64)>,
    /// In tests: the always-on figure is read only once this is told.
    #[cfg(test)]
    pub gate: Option<Arc<tokio::sync::Notify>>,
}

impl std::fmt::Debug for Hunts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hunts")
            .field("homes", &self.homes)
            .field("ending", &self.ending)
            .field("giving", &self.giving)
            .field("retry", &self.retry)
            .finish()
    }
}

impl Hunts {
    /// A home that is gone takes its mission with it.
    pub fn remove(&mut self, home: &str) {
        self.homes.remove(home);
        self.ending.remove(home);
        self.giving.remove(home);
        self.retry.remove(home);
    }
}

/// Reads every home's mission from `home.db`; one that cannot be read is
/// left out, and kept as it is until a new one starts.
pub fn load(home: &rusqlite::Connection) -> Result<Hunts, String> {
    let mut st = home
        .prepare("SELECT home, doc FROM energy_hunt")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut out = Hunts::default();
    for (h, doc) in rows {
        match Mission::of(&doc) {
            Some(x) => {
                out.homes.insert(h, x);
            }
            None => tracing::warn!("energy_hunt: the mission of {h} cannot be read"),
        }
    }
    Ok(out)
}

/// Keeps a new mission in `home.db`, whole, in place of the last.
async fn store(core: &Arc<Core>, home: &str, x: &Mission) -> Result<(), ApiError> {
    let (home, doc) = (home.to_owned(), x.doc());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO energy_hunt (home, doc) VALUES (?1, ?2)",
                    params![home, doc],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    Ok(())
}

/// Writes parts of a mission that exists (`$.<field>` and its value), the
/// rest as stored, only where its row still stands: an update of that row,
/// never a new one, so that a home's state forgotten meanwhile (a move-out,
/// a removal, a move away) is not brought back. Whether the row stood.
fn set_fields(
    conn: &rusqlite::Connection,
    home: &str,
    id: &str,
    fields: &[(&str, Json)],
) -> Result<bool, String> {
    let set: String = (0..fields.len())
        .map(|i| format!(", ?{}, json(?{})", 3 + 2 * i, 4 + 2 * i))
        .collect();
    let sql = format!(
        "UPDATE energy_hunt SET doc = json_set(doc{set}) WHERE home = ?1 AND json_extract(doc, '$.id') = ?2"
    );
    let mut args = vec![home.to_owned(), id.to_owned()];
    for (field, value) in fields {
        args.push(format!("$.{field}"));
        args.push(value.to_string());
    }
    conn.execute(&sql, rusqlite::params_from_iter(args))
        .map(|n| n > 0)
        .map_err(|e| e.to_string())
}

/// Keeps one part of a running or ended mission (who joined, the keep-on
/// list, when it was shown), the rest as stored, so that no write undoes
/// another's; nothing where its row is gone.
async fn store_part(
    core: &Arc<Core>,
    home: &str,
    id: &str,
    part: &'static str,
    value: Json,
) -> Result<(), ApiError> {
    let (home, id) = (home.to_owned(), id.to_owned());
    core.db
        .call(move |dbs| set_fields(&dbs.home, &home, &id, &[(part, value)]))
        .await?;
    Ok(())
}

/// Removes a home's mission from `home.db`: its home is removed or moves
/// away.
pub fn forget(conn: &rusqlite::Connection, home: &str) -> Result<(), String> {
    conn.execute("DELETE FROM energy_hunt WHERE home = ?1", params![home])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ who

/// Whether the reader takes part: an administrator, a resident of the home,
/// or a wall panel's own person (`panel`); never a guest or the inner
/// circle.
fn takes_part(m: &Model, p: &Principal, panel: bool) -> bool {
    panel || crate::presence::sees_household(m, &p.home, p)
}

/// Whether the reader is a wall panel's own person: the person a panel of
/// the home is signed in as (panels.rs).
pub(super) async fn on_panel(core: &Core, p: &Principal) -> bool {
    crate::panels::people_of(core, &p.home).await.contains(&p.person)
}

/// Whether the reader leads missions: an administrator or one of the
/// home's parents, never a wall panel (`panel`), whoever it is signed in
/// as: a shared screen on the wall starts, ends and gives nothing. The
/// power-down hour's rule too (energy/power_down.rs).
pub(super) fn may_lead(core: &Core, p: &Principal, panel: bool) -> bool {
    !panel && (p.is_admin() || crate::calendars::kids::is_parent(core, p))
}

/// Leading refused: not an administrator or a parent, or a wall panel.
fn not_leading() -> ApiError {
    ApiError::forbidden(
        "only an administrator or one of the home's parents leads a power hunt, never from a wall panel",
    )
}

async fn need_lead(core: &Core, p: &Principal) -> Result<(), ApiError> {
    if may_lead(core, p, on_panel(core, p).await) {
        Ok(())
    } else {
        Err(not_leading())
    }
}

/// What a reader may be shown of a mission's devices: the devices they may
/// see, never one in a room given to another person (but to an
/// administrator).
struct Shown<'a> {
    m: &'a Model,
    p: &'a Principal,
    /// The rooms given to one person, as the rooms and always on read
    /// them (rooms.rs, Decision 27).
    owners: HashMap<String, String>,
}

impl<'a> Shown<'a> {
    fn of(m: &'a Model, p: &'a Principal) -> Shown<'a> {
        Shown {
            m,
            p,
            owners: super::rooms::owners_for(m, p),
        }
    }

    fn sees(&self, device: &str) -> bool {
        let Some(d) = self.m.devices.get(device) else {
            return false;
        };
        self.p.device_right(self.m, device) >= Right::See
            && super::rooms::named_with(self.m, &self.owners, &self.p.person, d)
    }

    /// A device as a card (`EnergyHuntCard`).
    fn card(&self, c: &Candidate) -> Json {
        json!({
            "device": c.device,
            "part": c.part,
            "standby_watts": round(c.watts, 1),
            "measured": c.measured,
            "off": is_off(self.m, &c.device, &c.part),
            "control": self.p.device_right(self.m, &c.device) >= Right::Control,
        })
    }
}

/// Whether a part is a meter, a source or a charger, never a card: a part
/// whose energy role is other than `consumer` or waits for its question, as
/// the live topic reads a role (live.rs, `counting`: its effective role,
/// energy/roles.rs, with the home's roles set `set`), and a part with an EV
/// charger or a store of energy.
fn not_a_consumer(m: &Model, set: &super::roles::SetRoles, d: &crate::model::DeviceRec, part: &str) -> bool {
    let c = super::live::counting(m, set, d, part);
    c.role.is_some_and(|r| r != super::live::Role::Consumer)
        || c.asked.is_some()
        || ["ev_charger", "energy_storage"]
            .iter()
            .any(|cap| d.part_capability(part, cap).is_some())
}

/// The devices a start would offer of an always-on figure, the largest
/// first, at most [`MAX_OFFERED`]: the parts of the home's own devices that
/// switch (`onoff`), above 0.0 W as a card says it, without the kinds a home
/// needs on and never a meter, a source or a charger ([`not_a_consumer`]). A
/// part that measures its own power is measured; any other is an estimate.
pub fn offered(m: &Model, home: &str, a: &AlwaysOn) -> Vec<Candidate> {
    let set = super::roles::SetRoles::of(m, home);
    let mut out: Vec<Candidate> = a
        .parts
        .iter()
        .filter(|x| x.watts.is_finite() && round(x.watts, 1) > 0.0)
        .filter_map(|x| {
            let d = m.devices.get(&x.device).filter(|d| d.home == home)?;
            let switches = d.part_capability(&x.part, "onoff").is_some();
            let needed = [d.kind.as_str(), d.part_kind(&x.part).as_str()]
                .iter()
                .any(|k| NEVER.contains(k))
                || not_a_consumer(m, &set, d, &x.part);
            (switches && !needed).then(|| Candidate {
                device: x.device.clone(),
                part: x.part.clone(),
                watts: x.watts,
                measured: !x.estimated && d.part_capability(&x.part, "power_measurement").is_some(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.watts.total_cmp(&a.watts));
    let mut seen = BTreeSet::new();
    out.retain(|c| seen.insert((c.device.clone(), c.part.clone())));
    out.truncate(MAX_OFFERED);
    out
}

// ------------------------------------------------------------------ the answer

/// The lists of `home` with rewards that `p` may configure, by id and name
/// (`with_rewards`, lists/more.rs): where a mission's or a power-down
/// hour's stars may go.
pub(super) fn star_lists(m: &Model, p: &Principal, with_rewards: &[String]) -> Vec<Json> {
    with_rewards
        .iter()
        .filter(|id| m.device_home(id) == Some(p.home.as_str()))
        .filter(|id| p.device_right(m, id) >= Right::Configure)
        .filter_map(|id| m.devices.get(id))
        .map(|d| json!({ "list": d.id, "name": d.name }))
        .collect()
}

/// A home's mission as `p` takes part in it (`EnergyHunt`); `panel`: the
/// reader is a wall panel's own person.
fn answer(m: &Model, p: &Principal, panel: bool, lead: bool, with_rewards: &[String]) -> Json {
    let none = json!({ "state": "none", "may_lead": lead });
    let Some(x) = m.hunt.homes.get(&p.home) else {
        return none;
    };
    if !takes_part(m, p, panel) {
        return none;
    }
    let running = x.running();
    let shown = Shown::of(m, p);
    let mut v = json!({
        "state": if running { "running" } else { "ended" },
        "may_lead": lead,
        "id": x.id,
        "started": format_rfc3339(x.started),
        "ends": format_rfc3339(x.ends),
        "baseline": x.baseline.json(),
        "cards": x.cards().filter(|c| shown.sees(&c.device)).map(|c| shown.card(c)).collect::<Vec<_>>(),
        "team": x.joined.len(),
        "hunting": x.joined.contains(&p.person),
    });
    if running {
        let (now, found) = x.now(m);
        v["now_watts"] = json!(round(now, 1));
        v["phones"] = json!(phones(now));
        v["found"] = json!(found);
    }
    if let Some(e) = x.ended {
        v["ended"] = json!(format_rfc3339(e));
        if x.early {
            v["ended_early"] = json!(true);
        }
    }
    if lead {
        v["by"] = json!(x.by);
        // Only the devices the reader may see.
        v["keep_on"] = json!(x.keep_on.iter().filter(|d| shown.sees(d)).collect::<Vec<_>>());
        v["joined"] = json!(x.joined);
        v["kept"] = x
            .offered
            .iter()
            .filter(|c| x.keep_on.contains(&c.device) && shown.sees(&c.device))
            .map(|c| shown.card(c))
            .collect();
    }
    if let Some(s) = x.shown {
        v["shown"] = json!(format_rfc3339(s));
    }
    if let Some(r) = &x.result {
        let mut j = r.json();
        let saved = x.baseline.watts - r.watts;
        j["saved_watts"] = json!(round(saved, 1));
        j["saved_year_wh"] = json!(round(saved * YEAR_HOURS, 0));
        if let (Some(price), Some(cur)) = (
            r.price.or(x.baseline.price),
            r.currency.as_ref().or(x.baseline.currency.as_ref()),
        ) {
            j["saved_year_cost"] = json!(round(saved * YEAR_HOURS / 1000.0 * price, 2));
            j["currency"] = json!(cur);
        }
        v["result"] = j;
    }
    if !running {
        v["suggested_stars"] = json!(x.suggested());
    }
    match &x.stars {
        Some(g) => {
            let mut s = json!({ "stars": g.stars, "at": format_rfc3339(g.at) });
            if lead {
                s["list"] = json!(g.list);
            }
            v["stars"] = s;
        }
        // A wall panel gives no stars.
        None if !running && !x.joined.is_empty() && !panel => {
            let lists = star_lists(m, p, with_rewards);
            if !lists.is_empty() {
                v["star_lists"] = json!(lists);
            }
        }
        None => {}
    }
    v
}

/// The mission as the asker reads it now.
async fn read(core: &Arc<Core>, p: &Principal) -> Json {
    let panel = on_panel(core, p).await;
    let lead = may_lead(core, p, panel);
    let with_rewards = crate::lists::more::with_rewards(core);
    let m = lock(&core.model);
    answer(&m, p, panel, lead, &with_rewards)
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/hunt", get(get_hunt).post(start))
        .route("/energy/hunt/offer", get(offer))
        .route("/energy/hunt/end", post(end))
        .route("/energy/hunt/keep-on", put(keep_on))
        .route("/energy/hunt/join", post(join))
        .route("/energy/hunt/show", post(show))
        .route("/energy/hunt/stars", post(stars))
}

async fn get_hunt(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    ok(read(&core, &p).await)
}

/// A keep-on list as the API takes it: devices of the request's home the
/// asker may be shown (never one in a room given to another person), each
/// once, at most [`MAX_KEEP_ON`].
fn checked_keep_on(m: &Model, p: &Principal, list: &[String]) -> Result<Vec<String>, ApiError> {
    if list.len() > MAX_KEEP_ON {
        return Err(ApiError::invalid("/keep_on", "at most 50 devices"));
    }
    let shown = Shown::of(m, p);
    let mut out: Vec<String> = Vec::new();
    for (i, d) in list.iter().enumerate() {
        if !shown.sees(d) {
            return Err(ApiError::invalid(
                format!("/keep_on/{i}"),
                "a device of this home",
            ));
        }
        if !out.contains(d) {
            out.push(d.clone());
        }
    }
    Ok(out)
}

/// The always-on figure for `p` now, with the devices a start would offer:
/// those `p` may be shown, as the start sheet shows them.
async fn figure_now(
    core: &Arc<Core>,
    p: &Principal,
    now: i64,
) -> Result<Option<(Figure, Vec<Candidate>)>, ApiError> {
    let Some(a) = always_on(core, p, now).await? else {
        return Ok(None);
    };
    let Some(f) = Figure::of(&a) else {
        return Ok(None);
    };
    let m = lock(&core.model);
    let shown = Shown::of(&m, p);
    let list = offered(&m, &p.home, &a)
        .into_iter()
        .filter(|c| shown.sees(&c.device))
        .collect();
    Ok(Some((f, list)))
}

async fn offer(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    need_lead(&core, &p).await?;
    let now = now_ms();
    let got = figure_now(&core, &p, now).await?;
    let m = lock(&core.model);
    let shown = Shown::of(&m, &p);
    ok(match got {
        Some((f, list)) => json!({
            "baseline": f.json(),
            "cards": list.iter().map(|c| shown.card(c)).collect::<Vec<_>>(),
        }),
        None => json!({ "cards": [] }),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    #[serde(default)]
    keep_on: Vec<String>,
}

fn none_runs() -> ApiError {
    ApiError::conflict("no power hunt runs")
}

async fn start(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<New>) -> R {
    need_lead(&core, &p).await?;
    let runs = |m: &Model| {
        m.hunt.homes.get(&p.home).is_some_and(Mission::running)
            || m.hunt.ending.contains(&p.home)
            || m.hunt.giving.contains(&p.home)
    };
    let keep_on = {
        let m = lock(&core.model);
        if runs(&m) {
            return Err(ApiError::conflict("a power hunt runs already"));
        }
        checked_keep_on(&m, &p, &b.keep_on)?
    };
    let now = now_ms();
    let Some((baseline, offered)) = figure_now(&core, &p, now).await? else {
        return Err(ApiError::conflict(
            "nothing is known yet of what the home draws all the time",
        ));
    };
    let (x, before) = {
        let mut m = lock(&core.model);
        if runs(&m) {
            return Err(ApiError::conflict("a power hunt runs already"));
        }
        let x = Mission {
            id: homesm_base::ids::new("hn_"),
            by: p.person.clone(),
            started: now,
            ends: ends_of(m.tz_of(&p.home), now),
            ended: None,
            early: false,
            baseline,
            offered,
            keep_on,
            joined: Vec::new(),
            shown: None,
            result: None,
            stars: None,
        };
        // The last mission gives way to the new one.
        let before = m.hunt.homes.insert(p.home.clone(), x.clone());
        (x, before)
    };
    if let Err(e) = store(&core, &p.home, &x).await {
        let mut m = lock(&core.model);
        match before {
            Some(b) => m.hunt.homes.insert(p.home.clone(), b),
            None => m.hunt.homes.remove(&p.home),
        };
        return Err(e);
    }
    // The deadlines' timer takes its end.
    core.wake.notify_one();
    created(read(&core, &p).await)
}

/// Puts the mission a demo's home began at `started` in place of the one it
/// has (demo/past.rs): its number and its cards as a start then would have
/// taken them, from the days before it, which are written by now.
pub(crate) async fn put_past(
    core: &Arc<Core>,
    p: &Principal,
    started: i64,
    joined: Vec<String>,
) -> Result<(), String> {
    let Some((baseline, offered)) = figure_now(core, p, started).await.map_err(|e| e.message)? else {
        return Err("a power hunt: nothing is known of what the home drew all the time then".into());
    };
    let x = Mission {
        id: homesm_base::ids::new("hn_"),
        by: p.person.clone(),
        started,
        ends: ends_of(lock(&core.model).tz_of(&p.home), started),
        ended: None,
        early: false,
        baseline,
        offered,
        keep_on: Vec::new(),
        joined,
        shown: None,
        result: None,
        stars: None,
    };
    store(core, &p.home, &x).await.map_err(|e| e.message)?;
    lock(&core.model).hunt.homes.insert(p.home.clone(), x);
    core.wake.notify_one();
    Ok(())
}

/// Marks a home's running mission as ending, so that nothing else ends it
/// meanwhile: its id and its starter as a person of the home (none when
/// they are gone). None when none runs, or one is ending already.
fn begin_end(m: &mut Model, home: &str) -> Option<(String, Option<Principal>)> {
    let x = m.hunt.homes.get(home).filter(|x| x.running())?;
    let (id, by) = (x.id.clone(), x.by.clone());
    if !m.hunt.ending.insert(home.to_owned()) {
        return None;
    }
    Some((id, crate::pictures::asker(m, home, &by)))
}

/// Ends a mission [`begin_end`] marked: at its end, its result is the
/// always-on figure of its own 7 days as its starter gets it, the window
/// ending at `at`; ended early, it has none, as that window would
/// be mostly the week before it.
async fn complete(
    core: &Arc<Core>,
    home: &str,
    id: &str,
    starter: Option<Principal>,
    at: i64,
    early: bool,
) -> Result<(), ApiError> {
    let figure = match (&starter, early) {
        (Some(p), false) => always_on(core, p, at).await,
        _ => Ok(None),
    };
    let x = {
        let mut m = lock(&core.model);
        m.hunt.ending.remove(home);
        let Some(x) = m.hunt.homes.get_mut(home).filter(|x| x.id == id && x.running()) else {
            return Ok(());
        };
        x.ended = Some(at);
        x.early = early;
        x.result = match &figure {
            Ok(Some(a)) => Figure::of(a),
            _ => None,
        };
        x.clone()
    };
    if let Err(e) = &figure {
        tracing::warn!("power hunt: the result of {home}: {}", e.message);
    }
    // Its end alone, where its row still stands.
    let fields = [
        ("ended", json!(at)),
        ("early", json!(early)),
        ("result", serde_json::to_value(&x.result).unwrap_or(Json::Null)),
    ];
    let (h, i) = (home.to_owned(), id.to_owned());
    let kept = core
        .db
        .call(move |dbs| set_fields(&dbs.home, &h, &i, &fields))
        .await;
    let mut m = lock(&core.model);
    m.hunt.retry.remove(home);
    match kept {
        Ok(true) => Ok(()),
        // Its home's state was forgotten meanwhile: so is the mission.
        Ok(false) => {
            if m.hunt.homes.get(home).is_some_and(|y| y.id == id) {
                m.hunt.homes.remove(home);
            }
            Ok(())
        }
        // Not kept: it runs on, as it does on disk; the timer tries again
        // a minute on, a person by asking again.
        Err(e) => {
            if let Some(y) = m.hunt.homes.get_mut(home).filter(|y| y.id == id) {
                y.ended = None;
                y.early = false;
                y.result = None;
            }
            if !early {
                m.hunt.retry.insert(home.to_owned(), now_ms() + RETRY_END);
                drop(m);
                core.wake.notify_one();
            }
            Err(e.into())
        }
    }
}

async fn end(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    need_lead(&core, &p).await?;
    let Some((id, starter)) = begin_end(&mut lock(&core.model), &p.home) else {
        return Err(none_runs());
    };
    // In a task of its own: a client that goes away meanwhile never leaves
    // the mission marked as ending, unable to end or to start again.
    let (core2, home) = (core.clone(), p.home.clone());
    tokio::spawn(async move { complete(&core2, &home, &id, starter, now_ms(), true).await })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))??;
    ok(read(&core, &p).await)
}

/// The end of the first running mission of any home: on the deadlines'
/// timer.
pub fn next_due(core: &Core) -> Option<i64> {
    if core.is_safe_mode() {
        return None;
    }
    let m = lock(&core.model);
    // A home with energy off ends its mission once it is on again.
    m.hunt
        .homes
        .iter()
        .filter(|(h, x)| m.energy.on(h) && x.running() && !m.hunt.ending.contains(*h))
        .map(|(h, x)| m.hunt.retry.get(h).map_or(x.ends, |r| x.ends.max(*r)))
        .min()
}

/// Ends the missions whose end has come; on every wake of the deadlines'
/// task, and at once after a restart past an end.
pub fn due(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    let now = now_ms();
    let todo: Vec<(String, String, Option<Principal>, i64)> = {
        let mut m = lock(&core.model);
        let homes: Vec<(String, i64)> = m
            .hunt
            .homes
            .iter()
            .filter(|(h, x)| {
                m.energy.on(h)
                    && x.running()
                    && x.ends <= now
                    && m.hunt.retry.get(*h).is_none_or(|r| *r <= now)
            })
            .map(|(h, x)| (h.clone(), x.ends))
            .collect();
        homes
            .into_iter()
            .filter_map(|(h, ends)| begin_end(&mut m, &h).map(|(id, s)| (h, id, s, ends)))
            .collect()
    };
    for (home, id, starter, ends) in todo {
        let core = core.clone();
        tokio::spawn(async move {
            if let Err(e) = complete(&core, &home, &id, starter, ends, false).await {
                tracing::warn!("power hunt: ending the mission of {home}: {}", e.message);
            }
        });
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepOn {
    keep_on: Vec<String>,
}

async fn keep_on(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<KeepOn>) -> R {
    need_lead(&core, &p).await?;
    let (id, list) = {
        let mut m = lock(&core.model);
        let sent = checked_keep_on(&m, &p, &b.keep_on)?;
        let running = m
            .hunt
            .homes
            .get(&p.home)
            .filter(|x| x.running() && !m.hunt.ending.contains(&p.home));
        let Some(x) = running else {
            return Err(none_runs());
        };
        // What the asker may not see stays as it was; what they
        // sent stands for the rest.
        let shown = Shown::of(&m, &p);
        let mut list: Vec<String> = x.keep_on.iter().filter(|d| !shown.sees(d)).cloned().collect();
        for d in sent {
            if !list.contains(&d) {
                list.push(d);
            }
        }
        if list.len() > MAX_KEEP_ON {
            return Err(ApiError::invalid("/keep_on", "at most 50 devices"));
        }
        let id = x.id.clone();
        if let Some(x) = m.hunt.homes.get_mut(&p.home) {
            x.keep_on = list.clone();
        }
        (id, list)
    };
    store_part(&core, &p.home, &id, "keep_on", json!(list)).await?;
    ok(read(&core, &p).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    who: Option<String>,
}

async fn join(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Join>) -> R {
    let panel = on_panel(&core, &p).await;
    let x = {
        let mut m = lock(&core.model);
        let who = match b.who {
            Some(w) => {
                if !panel {
                    return Err(ApiError::forbidden(
                        "only a wall panel's own person names who takes part",
                    ));
                }
                // A child of the home whom the panel's person sees, as `GET
                // /people` lists them for its "Who is hunting?".
                let child =
                    crate::api::listed(&m, &p, true, &w) && crate::calendars::kids::is_child(&m, &p.home, &w);
                if !child {
                    return Err(ApiError::invalid("/who", "a child of the home"));
                }
                w
            }
            None => {
                if !crate::calendars::kids::is_child(&m, &p.home, &p.person) {
                    return Err(ApiError::forbidden("only a child of the home takes part"));
                }
                p.person.clone()
            }
        };
        let ending = m.hunt.ending.contains(&p.home);
        let Some(x) = m.hunt.homes.get_mut(&p.home).filter(|x| x.running() && !ending) else {
            return Err(none_runs());
        };
        if x.joined.contains(&who) {
            None
        } else if x.joined.len() >= MAX_JOINED {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "at most 50 take part",
            ));
        } else {
            x.joined.push(who.clone());
            Some((x.id.clone(), x.joined.clone(), who))
        }
    };
    if let Some((id, joined, who)) = x
        && let Err(e) = store_part(&core, &p.home, &id, "joined", json!(joined)).await
    {
        // Not kept: they did not join, as on disk; whoever joined meanwhile
        // stays.
        let mut m = lock(&core.model);
        if let Some(y) = m.hunt.homes.get_mut(&p.home).filter(|y| y.id == id) {
            y.joined.retain(|j| *j != who);
        }
        return Err(e);
    }
    ok(read(&core, &p).await)
}

/// What Show a grown-up says in the Home chat, in the home's language.
pub fn message(x: &Mission, m: &Model, lang: &str) -> String {
    let w = words(lang);
    let from = whole(x.baseline.watts);
    if let Some(r) = &x.result {
        let saved = whole(x.baseline.watts - r.watts);
        if saved <= 0 {
            return w.same.replace("{to}", &whole(r.watts).to_string());
        }
        // A year's energy and money of the watts saved, as the answer says them.
        let year = (x.baseline.watts - r.watts) * YEAR_HOURS / 1000.0;
        let price = r.price.or(x.baseline.price);
        let cur = r.currency.as_ref().or(x.baseline.currency.as_ref());
        let worth = match (price, cur) {
            (Some(p), Some(c)) => homesm_words::money(lang, c, &whole(year * p).to_string()),
            _ => w
                .year_energy
                .replace("{kwh}", &format!("{}", year.round() as i64)),
        };
        return w
            .saved
            .replace("{from}", &from.to_string())
            .replace("{to}", &whole(r.watts).to_string())
            .replace("{saved}", &saved.to_string())
            .replace("{worth}", &worth);
    }
    if x.running() {
        let (now, _) = x.now(m);
        let now = whole(now);
        return if now < from { w.down } else { w.hunting }
            .replace("{from}", &from.to_string())
            .replace("{now}", &now.to_string());
    }
    w.over.replace("{from}", &from.to_string())
}

/// Watts as said: whole.
fn whole(w: f64) -> i64 {
    w.round() as i64
}

async fn show(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let panel = on_panel(&core, &p).await;
    let now = now_ms();
    let (x, text) = {
        let mut m = lock(&core.model);
        if !takes_part(&m, &p, panel) {
            return Err(ApiError::forbidden("only who takes part shows a grown-up"));
        }
        let lang = m.home_language();
        let Some(x) = m.hunt.homes.get(&p.home).cloned() else {
            return Err(ApiError::conflict("no power hunt yet"));
        };
        if m.hunt.giving.contains(&p.home) {
            return Err(ApiError::conflict("its stars are being given: try again"));
        }
        if let Some(s) = x.shown.filter(|s| now - s < SHOW_EVERY) {
            let mut e = ApiError::limit_reached(Limit::HuntShow, "shown to a grown-up within the hour");
            e.retry_after_s = Some(((s + SHOW_EVERY - now) / 1000).max(1));
            return Err(e);
        }
        let text = message(&x, &m, &lang);
        // Taken now, so that a second press meanwhile is refused.
        if let Some(y) = m.hunt.homes.get_mut(&p.home) {
            y.shown = Some(now);
        }
        (x, text)
    };
    // Written as the home's, in the name of the one who pressed it while they are
    // in the Home chat, else of the one who started the mission, else of an
    // administrator of the home (a wall panel's person is in no conversation).
    let admin = {
        let m = lock(&core.model);
        m.people
            .values()
            .find(|x| crate::building::rights_in(&m, x, &p.home).is_some_and(|r| r.is_admin()))
            .map(|x| x.id.clone())
    };
    let mut savers = vec![p.person.clone()];
    for s in [Some(x.by.clone()), admin].into_iter().flatten() {
        if !savers.contains(&s) {
            savers.push(s);
        }
    }
    let mut refused = None;
    for saver in savers {
        let draft = crate::chat::write::HomeDraft {
            key: homesm_rules::MessageKey {
                // One key a press: the same key would answer with the message before.
                run: format!("hunt_{}_{now}", x.id),
                step: "show".into(),
                pass: 1,
            },
            conversation: "home".into(),
            parts: json!([{ "kind": "text", "text": text }]),
            mention: None,
            reply_to: None,
            still: None,
            buttons: Vec::new(),
            wait_until: None,
            quiet: false,
            source: None,
            store_by: now + STORE_WITHIN,
            saver: Some(saver),
        };
        refused = match crate::chat::write::home_message(&core, &p.home, draft, now).await {
            homesm_rules::Stored::Stored(_)
            | homesm_rules::Stored::Again { .. }
            | homesm_rules::Stored::Nobody => None,
            homesm_rules::Stored::Refused { code, why } => Some(match code.as_str() {
                "chat_off" => ApiError::chat_off(),
                "limit_reached" => ApiError::limit_reached(Limit::ChatPace, why),
                "not_member" => ApiError::conflict(
                    "nobody who pressed it, started the power hunt or administers the home is in the Home chat",
                ),
                _ => ApiError::internal(why),
            }),
        };
        if refused.as_ref().is_none_or(|e| e.code != "conflict") {
            break;
        }
    }
    if let Some(e) = refused {
        // Nothing was posted: the hour is not taken.
        let mut m = lock(&core.model);
        if let Some(y) = m.hunt.homes.get_mut(&p.home).filter(|y| y.id == x.id) {
            y.shown = x.shown;
        }
        return Err(e);
    }
    store_part(&core, &p.home, &x.id, "shown", json!(now)).await?;
    ok(read(&core, &p).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stars {
    list: String,
    stars: u8,
}

/// The same stars for each child who joined and is a child of the home
/// still: one change of the list's stars, written in one
/// transaction with the mission marked as given, so that either nothing was
/// given or the mission says it was, and a retry is always safe; then each
/// child is told.
async fn stars(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Stars>) -> R {
    if !(1..=MAX_STARS).contains(&b.stars) {
        return Err(ApiError::invalid("/stars", "1 to 10 stars"));
    }
    // Never from a wall panel, whoever it is signed in as.
    if on_panel(&core, &p).await {
        return Err(not_leading());
    }
    let (given, gifts) = {
        let mut m = lock(&core.model);
        let is_list = m
            .devices
            .get(&b.list)
            .is_some_and(|d| d.module == crate::lists::MODULE && d.home == p.home);
        if !is_list || p.device_right(&m, &b.list) < Right::See {
            return Err(ApiError::not_found("list"));
        }
        if p.device_right(&m, &b.list) < Right::Configure {
            return Err(ApiError::forbidden(
                "only someone who may configure the list gives its stars",
            ));
        }
        let Some(x) = m.hunt.homes.get(&p.home) else {
            return Err(ApiError::conflict("no power hunt yet"));
        };
        if x.running() || m.hunt.ending.contains(&p.home) {
            return Err(ApiError::conflict("the power hunt still runs"));
        }
        if x.stars.is_some() || m.hunt.giving.contains(&p.home) {
            return Err(ApiError::conflict("this power hunt's stars are given already"));
        }
        let gifts: Vec<(String, u32)> = x
            .joined
            .iter()
            .filter(|c| {
                m.people.contains_key(*c)
                    && crate::api::of_home(&m, &p, c)
                    && crate::calendars::kids::is_child(&m, &p.home, c)
            })
            .map(|c| (c.clone(), u32::from(b.stars)))
            .collect();
        let mut given = x.clone();
        given.stars = Some(Given {
            list: b.list.clone(),
            stars: b.stars,
            at: now_ms(),
            by: p.person.clone(),
        });
        m.hunt.giving.insert(p.home.clone());
        (given, gifts)
    };
    // In a task of its own: a client that goes away meanwhile never leaves
    // the stars half given, nor the mission marked as giving them.
    let (core2, home, list) = (core.clone(), p.home.clone(), b.list.clone());
    let cause = Cause::new(CauseBy::Person, &p.person);
    tokio::spawn(async move {
        let (h2, id, mark) = (home.clone(), given.id.clone(), given.stars.clone());
        let (i2, value) = (id.clone(), serde_json::to_value(&mark).unwrap_or(Json::Null));
        // The mark alone, where the mission's row still stands: a mission
        // forgotten meanwhile gives no one any.
        let written = crate::lists::more::give_stars_to(&core2, &list, &gifts, &cause, move |conn| {
            if set_fields(conn, &h2, &i2, &[("stars", value)])? {
                Ok(())
            } else {
                Err("the power hunt is gone".into())
            }
        })
        .await;
        let mut m = lock(&core2.model);
        m.hunt.giving.remove(&home);
        if written.is_ok()
            && let Some(x) = m.hunt.homes.get_mut(&home).filter(|x| x.id == id)
        {
            x.stars = mark;
        }
        written
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;
    ok(read(&core, &p).await)
}

// ------------------------------------------------------------------ words

homesm_words::words! {
    /// The words of Show a grown-up in one language; `{…}` filled in by
    /// [`message`].
    struct Words: "hunt." {
        /// Saved: `{from}`, `{to}`, `{saved}` watts, `{worth}` a year.
        saved,
        /// About the same: `{to}`.
        same,
        /// While it runs, down so far: `{from}`, `{now}`.
        down,
        /// While it runs, not down yet: `{now}`.
        hunting,
        /// Ended with no result: `{from}`.
        over,
        /// A year's energy without the home's price: `{kwh}`.
        year_energy,
    }
}

fn words(lang: &str) -> Words {
    Words::of(lang)
}

#[cfg(test)]
#[path = "hunt_tests.rs"]
mod tests;
