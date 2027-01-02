//! Energy as a switch of each home (docs/contracts/api.md, "Energy is a
//! switch"; architecture.md, "Energy"): off by default, turned on by an
//! administrator (`PATCH /system` with `energy_on`), kept in `home.db`'s
//! `energy_home` (a row for each home with energy on, with since when).
//!
//! Off, nothing of energy runs for the home: no Energy device is made or
//! kept up to date (one there is has its values unknown), no live state, no
//! day rollup or charging sessions, no budget check, no forecast reads, no
//! alerts, no digest, no power hunt or power-down hour, no calibration; every
//! energy request answers `409 energy_off` ([`gate`]). With no home on, the
//! energy tasks do not run at all. Its data stays: turned on again, the
//! rollup makes the closed days missing since from the rows kept.
//!
//! The upgrade to `home.db`'s format 12 leaves a mark (`meta`'s
//! `energy_decide`), and the first load after it turns energy on for each
//! home that has energy data or a device in an energy role ([`decide`]),
//! once, in one transaction with the mark's removal.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use homesm_base::time::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model};

/// The mark the upgrade to format 12 leaves in `meta`: the next load decides
/// each home's switch ([`decide`]).
pub const DECIDE: &str = "energy_decide";
/// The mark of one home to decide at the next load (`energy_decide:<home>`):
/// a home brought in from a package made before the switch.
const DECIDE_ONE: &str = "energy_decide:";

/// The tables of `home.db` whose rows of a home are its energy settings and
/// data: a home with one of them had energy in use before the switch.
const SETTINGS_TABLES: [&str; 8] = [
    "tariff_home",
    "energy_budget",
    "energy_alert",
    "energy_fix",
    "energy_bill",
    "energy_hunt",
    "energy_power_down",
    "energy_forecast",
];

/// Each home's switch: the homes with energy on, each with since when (ms).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Switch {
    on: BTreeMap<String, i64>,
}

impl Switch {
    /// Whether energy is on in `home`.
    pub fn on(&self, home: &str) -> bool {
        self.on.contains_key(home)
    }

    /// Whether energy is on in any home: the energy tasks run only then.
    pub fn any(&self) -> bool {
        !self.on.is_empty()
    }

    /// The homes with energy on.
    pub fn homes(&self) -> impl Iterator<Item = &String> {
        self.on.keys()
    }

    /// Since when energy is on in `home` (ms).
    pub fn since(&self, home: &str) -> Option<i64> {
        self.on.get(home).copied()
    }

    pub(crate) fn set(&mut self, home: &str, on: bool, at: i64) {
        if on {
            self.on.entry(home.to_owned()).or_insert(at);
        } else {
            self.on.remove(home);
        }
    }
}

/// `409 energy_off`: what every energy request of a home with energy off
/// answers.
pub fn off() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "energy_off", "energy is off in this home")
}

/// Refuses an energy request of a home with energy off ([`off`]).
pub fn need_on(m: &Model, home: &str) -> Result<(), ApiError> {
    if m.energy.on(home) { Ok(()) } else { Err(off()) }
}

/// Whether a path is an energy route's (`/api/v1/energy` and below it).
pub fn energy_path(path: &str) -> bool {
    path.strip_prefix("/api/v1/energy")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Before every route (lib.rs, `app`): a request of an energy route
/// ([`energy_path`]) of a home with energy off is answered [`off`], the same
/// for each. Who may ask is the route's own business: one who may not sign
/// in is let through, and the route refuses them as it would.
pub async fn gate(State(core): State<Arc<Core>>, req: Request, next: Next) -> Response {
    if !energy_path(req.uri().path()) {
        return next.run(req).await;
    }
    let (mut parts, body) = req.into_parts();
    let refused = match <Auth as FromRequestParts<Arc<Core>>>::from_request_parts(&mut parts, &core).await {
        Ok(Auth(p)) => !lock(&core.model).energy.on(&p.home),
        Err(_) => false,
    };
    if refused {
        return off().into_response();
    }
    next.run(Request::from_parts(parts, body)).await
}

// ------------------------------------------------------------------ what counts as energy

/// Whether a device is in an energy role: a part that counts energy (a
/// meter, a plug that measures power, the sun, a battery, a charger, a part
/// with an estimate, gas, water, heat), a price device or a solar forecast.
/// The home's Energy device is none.
pub fn energy_device(d: &DeviceRec) -> bool {
    if d.module == super::device::MODULE {
        return false;
    }
    let counts = super::roles::may_count(d)
        && d.info
            .parts
            .iter()
            .any(|p| !super::roles::fits(d, &p.part).is_empty());
    counts || d.part_capability(super::PRICE.1, super::PRICE.0).is_some() || super::forecast::forecaster(d)
}

/// Whether `home` has a device in an energy role ([`energy_device`]).
pub fn has_energy_device(m: &Model, home: &str) -> bool {
    m.devices.values().any(|d| d.home == home && energy_device(d))
}

/// Whether `home` had energy in use before the switch: a device in an
/// energy role, a closed day's document in `stats.db`, or a row of its own
/// in one of `home.db`'s energy tables.
pub fn decide(m: &Model, home_db: &Connection, stats: &Connection, home: &str) -> Result<bool, String> {
    if has_energy_device(m, home) {
        return Ok(true);
    }
    let e = |e: rusqlite::Error| e.to_string();
    let days: Option<i64> = stats
        .query_row("SELECT 1 FROM energy_day WHERE home = ?1 LIMIT 1", [home], |r| {
            r.get(0)
        })
        .optional()
        .map_err(e)?;
    if days.is_some() {
        return Ok(true);
    }
    for t in SETTINGS_TABLES {
        let has: Option<i64> = home_db
            .query_row(
                &format!("SELECT 1 FROM {t} WHERE home = ?1 LIMIT 1"),
                [home],
                |r| r.get(0),
            )
            .optional()
            .map_err(e)?;
        if has.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Each home's switch as `home.db` keeps it; after the upgrade to format
/// 12, decided first for every home ([`decide`]) and written with the
/// mark's removal in one transaction.
pub fn load(dbs: &crate::db::Dbs, m: &Model) -> Result<Switch, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mark: Option<String> = dbs
        .home
        .query_row("SELECT value FROM meta WHERE key = ?1", [DECIDE], |r| r.get(0))
        .optional()
        .map_err(e)?;
    // The homes of a package made before the switch, each decided alone.
    let ones: Vec<String> = {
        let mut st = dbs
            .home
            .prepare("SELECT key FROM meta WHERE key LIKE 'energy_decide:%'")
            .map_err(e)?;
        st.query_map([], |r| r.get::<_, String>(0))
            .map_err(e)?
            .flatten()
            .collect()
    };
    if mark.is_some() || !ones.is_empty() {
        let now = now_ms();
        let homes: Vec<String> = if mark.is_some() {
            m.homes().iter().map(|h| h.id.clone()).collect()
        } else {
            ones.iter()
                .filter_map(|k| k.strip_prefix(DECIDE_ONE))
                .filter(|h| m.is_home(h))
                .map(str::to_owned)
                .collect()
        };
        let mut on = Vec::new();
        for h in &homes {
            if decide(m, &dbs.home, &dbs.stats, h)? {
                on.push(h.clone());
            }
        }
        let tx = dbs.home.unchecked_transaction().map_err(e)?;
        for h in &on {
            tx.execute(
                "INSERT OR IGNORE INTO energy_home (home, since) VALUES (?1, ?2)",
                params![h, now],
            )
            .map_err(e)?;
        }
        tx.execute(
            "DELETE FROM meta WHERE key = ?1 OR key LIKE 'energy_decide:%'",
            [DECIDE],
        )
        .map_err(e)?;
        tx.commit().map_err(e)?;
        tracing::info!(
            "energy: on in {} of {} homes decided (those with energy data or a device in an energy role)",
            on.len(),
            homes.len()
        );
    }
    let mut st = dbs
        .home
        .prepare("SELECT home, since FROM energy_home")
        .map_err(e)?;
    let on = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(e)?
        .flatten()
        .collect();
    Ok(Switch { on })
}

/// Marks `home` to be decided by the upgrade's rule ([`decide`]) at the
/// next load: a home brought in from a package made before the switch,
/// whose devices and rows the load reads.
pub fn decide_later(conn: &Connection, home: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')",
        [format!("{DECIDE_ONE}{home}")],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Writes a home's switch: a row while on, none while off.
pub fn write(conn: &Connection, home: &str, on: bool, at: i64) -> Result<(), String> {
    if on {
        conn.execute(
            "INSERT OR IGNORE INTO energy_home (home, since) VALUES (?1, ?2)",
            params![home, at],
        )
    } else {
        conn.execute("DELETE FROM energy_home WHERE home = ?1", [home])
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The version of a home's switch for the record of changes (`energy`).
pub fn snap(conn: &Connection, home: &str) -> Option<Json> {
    let on: Option<i64> = conn
        .query_row("SELECT 1 FROM energy_home WHERE home = ?1", [home], |r| r.get(0))
        .optional()
        .ok()?;
    Some(json!({ "format": crate::changes::FORMAT, "on": on.is_some() }))
}

// ------------------------------------------------------------------ turning it on and off

/// Holds one turn of a switch at a time ([`turn`]).
static TURNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Turns energy on or off in `home` for `by`: written and recorded
/// (`energy.on`, `energy.off`, subject the home's id), then the model,
/// then the tasks follow ([`follow`]). Nothing when it is so already.
pub async fn turn(core: &Arc<Core>, home: &str, on: bool, by: Option<&str>) -> Result<(), ApiError> {
    // One turn at a time, read, written and followed whole.
    let _one = TURNING.lock().await;
    if lock(&core.model).energy.on(home) == on {
        return Ok(());
    }
    let now = now_ms();
    let (h, by2) = (home.to_owned(), by.map(str::to_owned));
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = crate::changes::snap(&tx, "energy", &h);
            write(&tx, &h, on, now)?;
            let what = if on { "energy.on" } else { "energy.off" };
            crate::changes::record(&tx, by2.as_deref(), what, &h, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).energy.set(home, on, now);
    core.bus.send(crate::events::Topic::System, Json::Null);
    follow(core, home, on).await;
    Ok(())
}

/// The tasks follow a home's switch: turned on, its Energy device is made
/// or back, and every energy task that is not running starts; turned off,
/// its Energy device's values become unknown, its live state, figures and
/// active alerts go, and a task with no home left ends by itself.
pub async fn follow(core: &Arc<Core>, home: &str, on: bool) {
    if on {
        start(core).await;
        // Its Energy device from the first answer on.
        super::device::ensure(core);
        super::device::start_task(core);
    } else {
        super::device::off(core, home);
        stop(core, home);
    }
    super::device::wake(core);
    core.wake.notify_one();
}

/// What runs for `home` stops, as with energy turned off: its live state,
/// its morning's forecast, its open alerts and a calibration that runs.
fn stop(core: &Arc<Core>, home: &str) {
    super::live::forget(core, home);
    super::forecast::forget(core, home);
    super::alerts::off(core, home);
    super::calibrate::off(core, home);
}

/// A home removed (installation.rs, `remove_empty`): as energy turned off,
/// its Energy device going with it, so the tasks end when no home is left
/// with energy on.
pub async fn removed(core: &Arc<Core>, home: &str) {
    super::device::forget(core, home);
    stop(core, home);
    super::device::wake(core);
    core.wake.notify_one();
}

/// Starts what energy keeps in the core while any home has it on: the
/// alerts' groups and quiet moments, the live state's task and the
/// forecast's; nothing with no home on.
pub async fn start(core: &Arc<Core>) {
    if !lock(&core.model).energy.any() {
        return;
    }
    let _ = super::alerts::load(core).await;
    super::live::start(core);
    super::forecast::start(core);
}

/// Whether a document of `home`'s rules reads the home's Energy device in
/// a trigger, a condition or a variable while energy is off there: those
/// values are unknown, so it does not fire and its condition does not hold
/// (`AutomationEntry.state.energy_off`).
pub fn reads_while_off(m: &Model, home: &str, doc: &Json) -> bool {
    if m.energy.on(home) {
        return false;
    }
    let Some(id) = super::device::of_home(m, home) else {
        return false;
    };
    fn names(v: &Json, id: &str) -> bool {
        match v {
            Json::String(s) => s == id,
            Json::Array(a) => a.iter().any(|x| names(x, id)),
            Json::Object(o) => o.values().any(|x| names(x, id)),
            _ => false,
        }
    }
    ["when", "if", "variables"]
        .iter()
        .any(|k| doc.get(*k).is_some_and(|v| names(v, &id)))
}

/// Whether any home has energy on: an energy task with none left ends.
pub fn any(core: &Core) -> bool {
    lock(&core.model).energy.any()
}

/// Whether energy is on in `home`.
pub fn on(core: &Core, home: &str) -> bool {
    lock(&core.model).energy.on(home)
}
