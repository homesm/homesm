//! The record of changes and undo (docs/contracts/api.md, "The record of
//! changes"; `contracts/schemas/change.schema.json`).
//!
//! Every change to the home's configuration is a row of `change` in
//! `home.db` with its subject as it was before and as the change left it:
//! two versions, each a small document with a format number, read from
//! `home.db` itself on the writer thread, [`snap`] before the write and
//! [`record`] after it. An undo puts the version before back with the
//! request a person would send for it, through the API's own router, so it
//! has that request's rights and checks, and is recorded like it.
//!
//! The changes made while one API request is served belong to it: the
//! middleware [`track`] gives the request a [`Ctx`], [`crate::db::Db`]
//! carries it to the writer thread with each call, and the answer names the
//! change it made in `X-Change`.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body as AxBody;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{DAY, format_rfc3339, now_ms};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Principal};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{FIRST_HOME, Model, Place, Right};

/// The format of the versions this program records.
pub const FORMAT: i64 = 1;
/// How long changes are kept.
pub const KEEP_MS: i64 = 365 * DAY;
/// Changes kept at most; the oldest go first.
pub const MAX_CHANGES: i64 = 10_000;
/// The versions of the newest changes are kept within this many bytes
/// together; older changes keep their row without them.
pub const MAX_VERSION_BYTES: i64 = 4 * 1024 * 1024;
/// One version at most, the size of the largest document; a larger one is
/// not kept.
pub const MAX_VERSION: usize = 64 * 1024;
/// Changes one request records, remembered for its answer.
const MAX_RECORDED: usize = 64;
const PAGE: usize = 50;
const MAX_PAGE: usize = 200;
/// Rows looked at for one page, when rights hide some.
const MAX_SCAN: usize = 2_000;

// ------------------------------------------------------------------ the request's changes

#[derive(Default)]
struct Inner {
    by: Option<String>,
    undoes: Option<i64>,
    /// The home the request is for: its changes are that home's.
    home: Option<String>,
    /// Changes recorded, with whether each can be undone.
    recorded: Vec<(i64, bool)>,
}

/// The changes one request makes: who makes them, the change an undo
/// undoes, and what was recorded.
#[derive(Clone, Default)]
pub struct Ctx(Arc<Mutex<Inner>>);

impl Ctx {
    fn new(by: Option<String>, undoes: Option<i64>, home: Option<String>) -> Ctx {
        Ctx(Arc::new(Mutex::new(Inner {
            by,
            undoes,
            home,
            recorded: Vec::new(),
        })))
    }
    fn push(&self, id: i64, undoable: bool) {
        let mut i = lock(&self.0);
        if i.recorded.len() >= MAX_RECORDED {
            i.recorded.remove(0);
        }
        i.recorded.push((id, undoable));
    }
    fn recorded(&self) -> Vec<(i64, bool)> {
        lock(&self.0).recorded.clone()
    }
    fn last_undoable(&self) -> Option<i64> {
        lock(&self.0).recorded.iter().rev().find(|r| r.1).map(|r| r.0)
    }
}

tokio::task_local! {
    static CTX: Ctx;
}

thread_local! {
    static CURRENT: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

/// The changes of the request this task serves, if any.
pub(crate) fn task_ctx() -> Option<Ctx> {
    CTX.try_with(Ctx::clone).ok()
}

/// On the writer thread: the request whose call runs now.
pub(crate) fn set_current(c: Option<Ctx>) {
    CURRENT.with(|x| *x.borrow_mut() = c);
}

fn current() -> Option<Ctx> {
    CURRENT.with(|x| x.borrow().clone())
}

/// On the writer thread: runs `f` as a change the core makes in `home`, by
/// no person (a device removed takes a tariff's device price with it),
/// whatever request's call runs; that call's comes back after.
pub(crate) fn as_core_in<T>(home: &str, f: impl FnOnce() -> T) -> T {
    let before = current();
    set_current(Some(Ctx::new(None, None, Some(home.to_owned()))));
    let out = f();
    set_current(before);
    out
}

/// The person of the request whose call runs now on the writer thread.
pub(crate) fn current_by() -> Option<String> {
    current().and_then(|c| lock(&c.0).by.clone())
}

/// The home of the request whose call runs now on the writer thread; the
/// first home for a change no request made.
pub(crate) fn current_home() -> String {
    current()
        .and_then(|c| lock(&c.0).home.clone())
        .unwrap_or_else(|| FIRST_HOME.to_owned())
}

/// Runs `f` as a request of `by` in `home` (the MCP server's calls), so that
/// the changes it records are that home's.
pub async fn in_home<T>(by: Option<String>, home: &str, f: impl std::future::Future<Output = T>) -> T {
    CTX.scope(Ctx::new(by, None, Some(home.to_owned())), f).await
}

/// After [`crate::db::record_change`], which keeps no versions: inside an
/// undo the change is tied to the one it undoes.
pub(crate) fn recorded_without_versions(home: &Connection) -> Result<(), String> {
    let Some(c) = current() else { return Ok(()) };
    let id = home.last_insert_rowid();
    let undoes = lock(&c.0).undoes;
    if undoes.is_some() {
        home.execute(
            "INSERT OR REPLACE INTO change_version (change, format, bytes, undoable, undoes) VALUES (?1, NULL, 0, 0, ?2)",
            params![id, undoes],
        )
        .map_err(|e| e.to_string())?;
    }
    c.push(id, false);
    Ok(())
}

/// Gives every changing API request its [`Ctx`], and names the change it
/// made in the answer's `X-Change`. A request an undo sends through the
/// program's service ([`Api`]) runs in the undo's: what it changes is
/// recorded as the undo's, tied to the change it undoes.
pub async fn track(State(core): State<Arc<Core>>, req: Request, next: Next) -> Response {
    let changing = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !changing || !req.uri().path().starts_with("/api/v1/") || task_ctx().is_some() {
        return next.run(req).await;
    }
    let p = crate::api::principal(
        &core,
        req.headers(),
        req.method(),
        crate::api::peer_of(req.extensions()),
        crate::access::Linked::of(req.extensions()),
    )
    .ok()
    .flatten();
    // The home the path names, else the one plain paths answer for.
    let home = req
        .extensions()
        .get::<crate::installation::InHome>()
        .map(|h| h.0.clone())
        .or_else(|| p.as_ref().map(|p| p.home.clone()));
    let ctx = Ctx::new(p.map(|p| p.person), None, home);
    let mut resp = CTX.scope(ctx.clone(), next.run(req)).await;
    if resp.status().is_success()
        && let Some(id) = ctx.last_undoable()
        && let Ok(v) = HeaderValue::from_str(&format!("c_{id}"))
    {
        resp.headers_mut().insert("x-change", v);
    }
    resp
}

// ------------------------------------------------------------------ versions

const DOCS: [&str; 4] = ["rule", "routine", "scene", "recipe"];

/// The kind of version a change's subject has, from the change's `what`.
fn version_kind(what: &str) -> Option<&'static str> {
    let (k, a) = what.split_once('.').unwrap_or((what, ""));
    Some(match (k, a) {
        ("place", _) => "place",
        ("device", "replaced") => "hardware",
        ("device", _) | ("helper", "added") | ("list", "added") | ("calendar", "added") => "device",
        ("helper", _) => "helper",
        ("person", "presence") => "presence",
        ("person", _) => "person",
        ("group", _) => "group",
        ("menu_preset", _) => "menu_preset",
        ("menu_everyone", _) => "menu_everyone",
        ("menu_person", _) => "menu_person",
        ("panel", _) => "panel",
        ("presence", _) => "household",
        ("quiet_hours", _) => "quiet_hours",
        ("energy_budget", _) => "energy_budget",
        ("chat", _) => "chat",
        // A home's energy switch, by the home's id.
        ("energy", _) => "energy",
        ("zones", _) => "zones",
        ("calendar", "changed") => "calendar",
        ("calendar_settings", _) => "calendar_settings",
        // Parts' energy settings an answer or a replacement wrote, by the
        // device; the home's energy settings, by the home's id.
        ("energy_role", _) => "energy_role",
        ("energy_settings", _) => "energy_settings",
        // A building's shared solar, by the common areas' id.
        ("energy_sharing", _) => "energy_sharing",
        // The home's holiday areas; a person's own keep no versions.
        ("holidays", _) => "holidays",
        ("adaptive_lighting", _) => "adaptive_lighting",
        ("room_lighting", _) => "room_lighting",
        ("system", _) => "system",
        // A home's tariffs, by the home's id; none of its own: no version.
        ("tariffs", _) => "tariffs",
        // A home's own time zone and location; its pauses keep no versions.
        ("home", "changed") => "home",
        ("module", _) => "module",
        // The homes a network serves; stopping and starting keep no versions.
        ("network", "changed") => "network",
        ("radio", _) => "radio",
        ("screen", _) => "screen",
        ("rule", _) => "rule",
        ("routine", _) => "routine",
        ("scene", _) => "scene",
        ("recipe", _) => "recipe",
        _ => return None,
    })
}

/// Changes that an undo can take back. A device or a person removed, a
/// password and the first run are not among them.
fn undone_action(what: &str) -> bool {
    matches!(
        what,
        "place.added"
            | "place.changed"
            | "place.removed"
            | "device.changed"
            | "device.replaced"
            | "helper.added"
            | "helper.changed"
            | "list.added"
            | "calendar.added"
            | "calendar.changed"
            | "calendar_settings.changed"
            | "energy_role.answered"
            | "energy_role.replaced"
            | "energy_settings.changed"
            | "energy_sharing.changed"
            | "holidays.changed"
            | "person.added"
            | "person.changed"
            | "person.presence"
            | "group.added"
            | "group.changed"
            | "menu_preset.added"
            | "menu_preset.changed"
            | "menu_everyone.changed"
            | "menu_person.changed"
            | "panel.added"
            | "panel.changed"
            | "presence.changed"
            | "quiet_hours.changed"
            | "energy_budget.changed"
            | "chat.changed"
            | "energy.on"
            | "energy.off"
            | "zones.changed"
            | "adaptive_lighting.changed"
            | "room_lighting.changed"
            | "room_lighting.removed"
            | "system.changed"
            | "tariffs.changed"
            | "home.changed"
            | "module.on"
            | "module.off"
            | "network.changed"
            | "radio.changed"
            | "screen.changed"
            | "screen.removed"
    ) || what
        .split_once('.')
        .is_some_and(|(k, a)| DOCS.contains(&k) && (a == "saved" || a == "deleted"))
}

fn parsed(text: Option<String>) -> Option<Json> {
    text.and_then(|t| serde_json::from_str(&t).ok())
}

/// The subject as one version, read from `home.db`; `None` when it does not
/// exist. `subject` is the id the change names: a place, a device, a person,
/// a module, a document; a screen's owner (`home`, `person:u_amy`,
/// `group:g_guests`, `panel:pn_hall`).
pub fn snap(home: &Connection, kind: &str, subject: &str) -> Option<Json> {
    match kind {
        "place" => crate::db::row_cached(home,
                "SELECT name, type, parent, ord, icon FROM place WHERE id = ?1",
                [subject],
                |r| {
                    let mut v = json!({ "format": FORMAT, "name": r.get::<_, String>(0)?, "type": r.get::<_, String>(1)?, "order": r.get::<_, i64>(3)? });
                    if let Some(p) = r.get::<_, Option<String>>(2)? {
                        v["parent"] = json!(p);
                    }
                    if let Some(i) = r.get::<_, Option<String>>(4)? {
                        v["icon"] = json!(i);
                    }
                    Ok(v)
                },
            )
            .ok(),
        "device" => crate::db::row_cached(home,
                "SELECT name, place, kind, hidden, parts, (SELECT icon FROM device_icon WHERE device = ?1), home FROM device WHERE id = ?1",
                [subject],
                |r| {
                    let parts = parsed(r.get::<_, Option<String>>(4)?).unwrap_or_else(|| json!({}));
                    let mut v = json!({ "format": FORMAT, "name": r.get::<_, String>(0)?, "kind": r.get::<_, String>(2)?, "hidden": r.get::<_, i64>(3)? != 0, "parts": parts });
                    if let Some(p) = r.get::<_, Option<String>>(1)? {
                        v["place"] = json!(p);
                    }
                    if let Some(i) = r.get::<_, Option<String>>(5)? {
                        v["icon"] = json!(i);
                    }
                    // The first home's devices leave it out, as every
                    // version from before homes does.
                    let h: String = r.get(6)?;
                    if h != FIRST_HOME {
                        v["home"] = json!(h);
                    }
                    Ok(v)
                },
            )
            .ok(),
        "helper" => parsed(
            crate::db::row_cached(home, "SELECT settings FROM helper WHERE device = ?1", [subject], |r| r.get(0))
                .ok(),
        ),
        // The hardware behind a device: its module, its id there, and the
        // parts the core names otherwise.
        "hardware" => crate::replace::snap(home, subject),
        "person" => crate::db::row_cached(home, "SELECT name, rights, colour, kids_name FROM person WHERE id = ?1", [subject], |r| {
                let mut v = json!({ "format": FORMAT, "name": r.get::<_, String>(0)?, "rights": parsed(r.get(1)?).unwrap_or_else(|| json!({ "home": "none" })) });
                if let Some(c) = r.get::<_, Option<String>>(2)? {
                    v["colour"] = json!(c);
                }
                if let Some(k) = r.get::<_, Option<String>>(3)? {
                    v["kids_name"] = json!(k);
                }
                Ok(v)
            })
            .ok()
            .map(|mut v| {
                // Always there, empty for none, so that undoing gives the groups back.
                v["groups"] = json!(crate::groups::member_in_db(home, subject));
                v
            }),
        "group" => crate::groups::snap(home, subject),
        "menu_preset" => crate::menus::snap(home, subject),
        // What a home's menus leave out for everyone, by the home's id.
        "menu_everyone" => crate::menus::snap_everyone(home, subject),
        // What administrators turn on and off for one person, by
        // `<home>/<person>`.
        "menu_person" => crate::menus::snap_person(home, subject),
        "panel" => crate::panels::snap(home, subject),
        "presence" => crate::presence::snap_settings(home, subject),
        "household" => crate::presence::snap_household(home),
        // A home's quiet hours, by the home's id.
        "quiet_hours" => crate::quiet::snap(home, subject),
        // A home's own tariffs, by the home's id; none while it uses the
        // installation's default.
        "tariffs" => crate::energy::tariffs::snap(home, subject),
        // A home's energy budget and goal, by the home's id: neither without a row.
        "energy_budget" => crate::energy::budget::snap(home, subject),
        // A home's chat settings, by the home's id: off without a row.
        "chat" => crate::chat::settings::snap(home, subject),
        // A home's energy switch, by the home's id: off without a row.
        "energy" => crate::energy::switch::snap(home, subject),
        // A home's zones for people, by the home's id.
        "zones" => crate::zones::snap(home, subject),
        // A calendar's settings, by its device's id.
        "calendar" => crate::calendars::snap(home, subject),
        // A home's calendar settings, by the home's id.
        "calendar_settings" => crate::calendars::snap_home_settings(home, subject),
        "energy_settings" => crate::energy::roles_api::settings_version(home, subject),
        // A building's shared solar: none while it is off.
        "energy_sharing" => crate::energy::sharing::snap(home),
        // A home's holiday areas, by the home's id; none while it has none of
        // its own (the country of its time zone).
        "holidays" => crate::holidays::snap(home, subject),
        // A home's Adaptive Lighting, by the home's id.
        "adaptive_lighting" => crate::adaptive::snap(home, subject),
        // A room's Room Lighting, by the room's id; none when it has none.
        "room_lighting" => crate::room_lighting::snap(home, subject),
        // A home's own time zone and location; none of its own, neither.
        "home" => {
            let mut v = json!({ "format": FORMAT });
            if let Ok((z, l)) = crate::db::row_cached(home,
                "SELECT time_zone, location FROM home_time WHERE home = ?1",
                [subject],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
            ) {
                if let Some(z) = z {
                    v["time_zone"] = json!(z);
                }
                if let Some((a, b)) = l.as_deref().and_then(crate::model::parse_location) {
                    v["location"] = json!({ "latitude": a, "longitude": b });
                }
            }
            Some(v)
        }
        "system" => {
            let mut v = json!({ "format": FORMAT, "name": "", "time_zone": "UTC" });
            let mut st = home
                .prepare(
                    "SELECT key, value FROM meta WHERE key IN ('name', 'time_zone', 'location', 'temperature_unit', 'map_source', 'map_search', 'map_radar', 'behind_web_server', 'own_page') ORDER BY key",
                )
                .ok()?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .ok()?;
            for (k, val) in rows.flatten() {
                let pair = |s: &str| {
                    let (a, b) = s.split_once(',')?;
                    Some((a.parse::<f64>().ok()?, b.to_owned()))
                };
                match k.as_str() {
                    "name" | "time_zone" => v[k.as_str()] = json!(val),
                    "temperature_unit" => v["units"] = json!({ "temperature": val }),
                    "map_source" => v["maps"]["source"] = json!(val),
                    "map_search" => v["maps"]["search"] = json!(val != "0"),
                    "map_radar" => v["maps"]["radar"] = json!(val),
                    "behind_web_server" => v["behind_web_server"] = json!(val == "1"),
                    "own_page" => v["own_page"] = serde_json::from_str(&val).unwrap_or_default(),
                    "location" => {
                        if let Some((a, b)) = pair(&val)
                            && let Ok(b) = b.parse::<f64>()
                        {
                            v["location"] = json!({ "latitude": a, "longitude": b });
                        }
                    }
                    _ => {}
                }
            }
            Some(v)
        }
        "module" => {
            let on: Option<i64> = crate::db::row_cached(home, "SELECT enabled FROM module WHERE id = ?1", [subject], |r| r.get(0))
                .ok();
            Some(json!({ "format": FORMAT, "enabled": on.unwrap_or(0) != 0 }))
        }
        "screen" => parsed(
            crate::db::row_cached(home,
                "SELECT document FROM screen WHERE home = ?1 AND owner = ?2",
                params![current_home(), subject],
                |r| r.get(0),
            )
            .ok(),
        ),
        // A network: the homes it serves; none, every home.
        "network" => {
            let (m, n) = crate::model::parse_network_subject(subject)?;
            let mut st = home
                .prepare_cached(
                    "SELECT home FROM network_home WHERE module = ?1 AND network = ?2
                     ORDER BY home != ?3, home",
                )
                .ok()?;
            let homes: Vec<String> = st
                .query_map(params![m, n, FIRST_HOME], |x| x.get(0))
                .ok()?
                .flatten()
                .collect();
            let mut v = json!({ "format": FORMAT });
            if !homes.is_empty() {
                v["homes"] = json!(homes);
            }
            Some(v)
        }
        // A radio: the room people put it in, if any.
        "radio" => {
            let (m, n, r) = crate::model::parse_radio_subject(subject)?;
            let place: Option<String> = crate::db::row_cached(home,
                    "SELECT place FROM radio_place WHERE module = ?1 AND network = ?2 AND radio = ?3",
                    params![m, n, r],
                    |x| x.get(0),
                )
                .ok();
            let mut v = json!({ "format": FORMAT });
            if let Some(p) = place {
                v["place"] = json!(p);
            }
            Some(v)
        }
        k if DOCS.contains(&k) => parsed(
            crate::db::row_cached(home,
                "SELECT document FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                params![current_home(), k, subject],
                |r| r.get(0),
            )
            .ok(),
        ),
        _ => None,
    }
}

/// A device's version (`change.schema.json`'s `device`) as the model holds
/// it, as [`snap`] reads it from `home.db`: taken under the model's lock
/// when a change is made, so that two changes each record their own.
pub fn device_version(d: &crate::model::DeviceRec) -> Json {
    let parts = serde_json::to_value(&d.parts).unwrap_or_else(|_| json!({}));
    let mut v =
        json!({ "format": FORMAT, "name": d.name, "kind": d.kind, "hidden": d.hidden, "parts": parts });
    if let Some(p) = &d.place {
        v["place"] = json!(p);
    }
    if let Some(i) = &d.icon {
        v["icon"] = json!(i);
    }
    // The first home's devices leave it out, as every version from before
    // homes does.
    if d.home != FIRST_HOME {
        v["home"] = json!(d.home);
    }
    v
}

/// Records a change made on the writer thread. `before` is the subject's
/// version read with [`snap`] before the write; the version it has now is
/// read here. `by` is the person who made it; when `None`, the person of the
/// request. Run for every change of the home, its statements and
/// [`snap`]'s are prepared once and kept.
pub fn record(
    home: &Connection,
    by: Option<&str>,
    what: &str,
    subject: &str,
    before: Option<Json>,
) -> Result<(), String> {
    let kind = version_kind(what).ok_or_else(|| format!("{what} keeps no versions"))?;
    let after = snap(home, kind, subject);
    record_versions(home, by, what, subject, before, after)
}

/// [`record`] with the version after given: a change of some parts of a
/// subject (an answer, a replacement), whose versions name those parts.
pub fn record_versions(
    home: &Connection,
    by: Option<&str>,
    what: &str,
    subject: &str,
    before: Option<Json>,
    after: Option<Json>,
) -> Result<(), String> {
    let ctx = current();
    let (ctx_by, undoes) = ctx
        .as_ref()
        .map(|c| {
            let i = lock(&c.0);
            (i.by.clone(), i.undoes)
        })
        .unwrap_or((None, None));
    let by = by.map(str::to_owned).or(ctx_by);
    let undoable = undone_action(what) && before != after;
    let (b, a) = (before.map(|v| v.to_string()), after.map(|v| v.to_string()));
    let fits = |t: &Option<String>| t.as_ref().is_none_or(|t| t.len() <= MAX_VERSION);
    let (b, a) = if fits(&b) && fits(&a) {
        (b, a)
    } else {
        (None, None)
    };
    let bytes = (b.as_ref().map_or(0, String::len) + a.as_ref().map_or(0, String::len)) as i64;
    let now = now_ms();
    crate::db::exec_cached(home, "SAVEPOINT change_record", []).map_err(|e| e.to_string())?;
    let r = (|| {
        crate::db::exec_cached(
            home,
            "INSERT INTO change (at, by, what, subject, before, after, home) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![now, by, what, subject, b, a, current_home()],
        )?;
        let id = home.last_insert_rowid();
        crate::db::exec_cached(
            home,
            "INSERT INTO change_version (change, format, bytes, undoable, undoes) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, FORMAT, bytes, undoable as i64, undoes],
        )?;
        prune(home, now)?;
        Ok::<i64, rusqlite::Error>(id)
    })();
    match r {
        Ok(id) => {
            crate::db::exec_cached(home, "RELEASE change_record", []).map_err(|e| e.to_string())?;
            if let Some(c) = ctx {
                c.push(id, undoable);
            }
            Ok(())
        }
        Err(e) => {
            let _ = home.execute_batch("ROLLBACK TO change_record; RELEASE change_record");
            Err(e.to_string())
        }
    }
}

/// Keeps the record within its limits: a year, [`MAX_CHANGES`] changes, and
/// the versions of the newest ones within [`MAX_VERSION_BYTES`].
fn prune(home: &Connection, now: i64) -> rusqlite::Result<()> {
    crate::db::exec_cached(
        home,
        "DELETE FROM change WHERE id < (SELECT id FROM change WHERE at >= ?1 ORDER BY id LIMIT 1)",
        [now - KEEP_MS],
    )?;
    crate::db::exec_cached(
        home,
        "DELETE FROM change WHERE id <= (SELECT max(id) FROM change) - ?1",
        [MAX_CHANGES],
    )?;
    crate::db::exec_cached(
        home,
        "DELETE FROM change_version WHERE change < (SELECT min(id) FROM change)",
        [],
    )?;
    let cut: Option<i64> = {
        let mut st = home.prepare_cached(
            "SELECT change, bytes FROM change_version WHERE bytes > 0 ORDER BY change DESC",
        )?;
        let mut rows = st.query([])?;
        let mut sum = 0i64;
        let mut cut = None;
        while let Some(r) = rows.next()? {
            sum += r.get::<_, i64>(1)?;
            if sum > MAX_VERSION_BYTES {
                cut = Some(r.get::<_, i64>(0)?);
                break;
            }
        }
        cut
    };
    if let Some(c) = cut {
        crate::db::exec_cached(
            home,
            "UPDATE change SET before = NULL, after = NULL
             WHERE id IN (SELECT change FROM change_version WHERE change <= ?1 AND bytes > 0)",
            [c],
        )?;
        crate::db::exec_cached(
            home,
            "UPDATE change_version SET bytes = 0 WHERE change <= ?1 AND bytes > 0",
            [c],
        )?;
    }
    Ok(())
}

// ------------------------------------------------------------------ reading the record

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    at: i64,
    by: Option<String>,
    what: String,
    subject: Option<String>,
    before: Option<String>,
    after: Option<String>,
    /// From `change_version`; rows recorded before versions were kept have none.
    version: Option<(Option<i64>, i64, bool)>,
    undoes: Option<i64>,
    undone_by: Option<i64>,
    /// `possible`, `changed_since`, `not_kept` or `not_possible`.
    undo: &'static str,
    /// The home it was made in.
    home: String,
}

const SELECT: &str = "SELECT c.id, c.at, c.by, c.what, c.subject, c.before, c.after,
    v.change IS NOT NULL, v.format, v.bytes, v.undoable, v.undoes, c.home
    FROM change c LEFT JOIN change_version v ON v.change = c.id";

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let has: bool = r.get(7)?;
    Ok(Row {
        id: r.get(0)?,
        at: r.get(1)?,
        by: r.get(2)?,
        what: r.get(3)?,
        subject: r.get(4)?,
        before: r.get(5)?,
        after: r.get(6)?,
        version: if has {
            Some((r.get(8)?, r.get(9)?, r.get::<_, i64>(10)? != 0))
        } else {
            None
        },
        undoes: r.get(11)?,
        undone_by: None,
        undo: "not_possible",
        home: r
            .get::<_, Option<String>>(12)?
            .unwrap_or_else(|| FIRST_HOME.to_owned()),
    })
}

/// The `what` as the API names it: older records said `system` and `setup`.
fn what_of(what: &str) -> String {
    match what {
        "system" => "system.changed".into(),
        "setup" => "setup.done".into(),
        w => w.to_owned(),
    }
}

/// The subject's id; the home's settings and the first run have none stored.
fn subject_of(r: &Row) -> String {
    r.subject.clone().unwrap_or_else(|| "home".into())
}

impl Row {
    fn kind(&self) -> Option<&'static str> {
        version_kind(&what_of(&self.what))
    }
    fn before_version(&self) -> Option<Json> {
        parsed(self.before.clone())
    }
    fn after_version(&self) -> Option<Json> {
        parsed(self.after.clone())
    }
    /// Whether its versions are kept. A rule's, a routine's, a scene's and a
    /// recipe's changes kept the whole documents before versions were.
    fn kept(&self) -> bool {
        match self.version {
            Some((Some(_), bytes, _)) => bytes > 0,
            Some((None, _, _)) => false,
            None => self
                .kind()
                .is_some_and(|k| DOCS.contains(&k) && (self.before.is_some() || self.after.is_some())),
        }
    }
    fn undoable(&self) -> bool {
        let what = what_of(&self.what);
        match self.version {
            Some((_, _, u)) => u,
            None => undone_action(&what) && self.kept() && self.before != self.after,
        }
    }
}

/// Works out whether the change can be undone now, on the writer thread.
fn judge(home: &Connection, r: &mut Row) {
    r.undone_by = home
        .query_row(
            "SELECT change FROM change_version WHERE undoes = ?1 ORDER BY change DESC LIMIT 1",
            [r.id],
            |x| x.get(0),
        )
        .ok();
    r.undo = if !r.undoable() {
        "not_possible"
    } else if !r.kept() {
        "not_kept"
    } else {
        match r.kind() {
            Some(k) if now_of(home, k, r) == r.after_version() && latest(home, r, k) => "possible",
            Some(_) => "changed_since",
            None => "not_possible",
        }
    };
}

/// The subject's version now, as a change of it is judged: for parts'
/// energy settings, those of the parts the change names.
fn now_of(home: &Connection, kind: &str, r: &Row) -> Option<Json> {
    if kind == "energy_role" {
        let parts = r
            .after_version()
            .map(|a| crate::energy::roles_api::parts_of(&a))
            .unwrap_or_default();
        return crate::energy::roles_api::role_version_of(home, &parts);
    }
    snap(home, kind, &subject_of(r))
}

/// Subjects whose changes follow each other: a helper's settings and its
/// device are one subject, and so are a device's parts' energy settings,
/// answered, replaced or changed.
fn family(kind: &str) -> &str {
    if matches!(kind, "helper" | "energy_role") {
        "device"
    } else {
        kind
    }
}

/// Whether no later change of the subject changed it. A later change that
/// left its version as it was (a password, being at home) does not count,
/// nor a later change and the undo of it.
fn latest(home: &Connection, r: &Row, kind: &str) -> bool {
    let Ok(mut st) = home.prepare_cached(
        "SELECT c.id, c.what, c.before IS c.after, v.undoes FROM change c
         LEFT JOIN change_version v ON v.change = c.id WHERE c.id > ?1 AND c.subject IS ?2",
    ) else {
        return false;
    };
    let Ok(rows) = st.query_map(params![r.id, r.subject], |x| {
        Ok((
            x.get::<_, i64>(0)?,
            x.get::<_, String>(1)?,
            x.get::<_, bool>(2)?,
            x.get::<_, Option<i64>>(3)?,
        ))
    }) else {
        return false;
    };
    let later: Vec<(i64, String, bool, Option<i64>)> = rows.flatten().collect();
    let undone: Vec<i64> = later.iter().filter_map(|l| l.3).filter(|u| *u > r.id).collect();
    !later.iter().any(|(id, what, same, undoes)| {
        !same
            && undoes.is_none_or(|u| u <= r.id)
            && !undone.contains(id)
            && version_kind(&what_of(what)).is_some_and(|k| family(k) == family(kind))
    })
}

/// Whether a person sees a change: an administrator every one; anyone else
/// those of what they may configure and of their own home screen.
fn may_see(p: &Principal, m: &Model, r: &Row) -> bool {
    // Another home's changes do not exist for the request.
    if r.home != p.home {
        return false;
    }
    // A calendar's settings: for those who may set them, and only while the
    // calendar exists for them, administrators included (api.md, "Owners,
    // levels and rights").
    if r.kind() == Some("calendar") {
        let s = subject_of(r);
        let needs = if p.is_admin() {
            Right::See
        } else {
            Right::Configure
        };
        return m.devices.contains_key(&s) && p.device_right(m, &s) >= needs;
    }
    if p.is_admin() {
        return true;
    }
    let s = subject_of(r);
    let configure_home = p.rights.home >= Right::Configure;
    match r.kind() {
        Some("place") => {
            if m.places.contains_key(&s) {
                p.place_right(m, &s) >= Right::Configure
            } else {
                configure_home
            }
        }
        Some("device" | "helper" | "hardware") => {
            if m.devices.contains_key(&s) {
                p.device_right(m, &s) >= Right::Configure
            } else {
                configure_home
            }
        }
        Some(k) if DOCS.contains(&k) => configure_home,
        Some("radio" | "adaptive_lighting" | "tariffs" | "energy_budget") => configure_home,
        Some("room_lighting") => {
            if m.places.contains_key(&s) {
                p.place_right(m, &s) >= Right::Configure
            } else {
                configure_home
            }
        }
        // Who may choose a network's homes: in a building, the building's
        // administrators.
        Some("network") => p.building && p.installation >= Right::Configure,
        Some("person" | "presence") => s == p.person,
        Some("group" | "menu_preset" | "menu_everyone" | "menu_person" | "panel") => false,
        Some("household" | "calendar_settings" | "energy_role" | "energy_settings") => configure_home,
        // A building's shared solar: its administrators with configure.
        Some("energy_sharing") => p.building && p.installation >= Right::Configure,
        // A person's own holiday area is theirs; the home's, administrators'.
        Some("holidays") => s == format!("{}/{}", p.home, p.person),
        Some("home") => crate::installation::may_set_time(m, p, &s),
        Some("screen") => s == format!("person:{}", p.person),
        _ => false,
    }
}

/// The names the answer shows: the subject's as it is now, else as its last
/// version has it, else the label an older record kept.
fn name_in(text: &Option<String>) -> Option<String> {
    let t = text.as_ref()?;
    match serde_json::from_str::<Json>(t) {
        Ok(v) => v.get("name").and_then(Json::as_str).map(str::to_owned),
        Err(_) => Some(t.clone()),
    }
}

fn change_json(m: &Model, r: &Row, doc_name: Option<String>, versions: bool) -> Json {
    let what = what_of(&r.what);
    let s = subject_of(r);
    let kind = match r.kind() {
        Some("helper" | "hardware" | "energy_role") => "device".to_owned(),
        Some(k) => k.to_owned(),
        None => what.split('.').next().unwrap_or("setup").to_owned(),
    };
    let name = match kind.as_str() {
        "place" | "room_lighting" => m.places.get(&s).map(|p| p.name.clone()),
        "device" => m.devices.get(&s).map(|d| d.name.clone()),
        "person" | "presence" => m.people.get(&s).map(|p| p.name.clone()),
        "group" => m.groups.by_id.get(&s).and_then(|g| g.name.clone()),
        "menu_preset" => m.menus.presets.get(&s).map(|x| x.name.clone()),
        "menu_person" => s
            .split_once('/')
            .and_then(|(_, u)| m.people.get(u))
            .map(|p| p.name.clone()),
        "household" => Some(m.meta.name.clone()).filter(|n| !n.is_empty()),
        "home" | "quiet_hours" | "tariffs" | "energy_budget" | "zones" | "adaptive_lighting" | "chat"
        | "energy" | "menu_everyone" | "energy_settings" | "energy_sharing" => {
            Some(m.home_name(&s)).filter(|n| !n.is_empty())
        }
        "screen" => match crate::screen::Owner::parse(&s) {
            Some(crate::screen::Owner::Person(u)) => m.people.get(&u).map(|p| p.name.clone()),
            Some(crate::screen::Owner::Group(g)) => m.groups.by_id.get(&g).and_then(|x| x.name.clone()),
            _ => None,
        },
        "system" | "setup" => Some(m.meta.name.clone()).filter(|n| !n.is_empty()),
        _ => doc_name,
    }
    .or_else(|| name_in(&r.after))
    .or_else(|| name_in(&r.before));
    let mut subject = json!({ "kind": kind, "id": s });
    if let Some(n) = name {
        subject["name"] = json!(n);
    }
    let mut v = json!({
        "id": format!("c_{}", r.id), "at": format_rfc3339(r.at), "what": what,
        "subject": subject, "undo": r.undo,
    });
    if let Some(b) = &r.by {
        v["by"] = json!(b);
        if let Some(p) = m.people.get(b) {
            v["by_name"] = json!(p.name);
        }
    }
    if let Some(u) = r.undoes {
        v["undoes"] = json!(format!("c_{u}"));
    }
    if let Some(u) = r.undone_by {
        v["undone_by"] = json!(format!("c_{u}"));
    }
    if versions && r.kept() {
        if let Some(b) = r.before_version() {
            v["before"] = b;
        }
        if let Some(a) = r.after_version() {
            v["after"] = a;
        }
    }
    v
}

/// The answers for rows, with the names of the documents they name.
fn answers(core: &Core, rows: &[Row], versions: bool) -> Vec<Json> {
    // The engine before the model (automation.rs, "Lock order").
    let names: Vec<Option<String>> = rows
        .iter()
        .map(|r| match r.kind() {
            Some(k) if DOCS.contains(&k) => crate::automation::name_of(core, &r.home, k, &subject_of(r)),
            // A network by the name its module gives it.
            Some("network") => crate::model::parse_network_subject(&subject_of(r)).and_then(|(m, n)| {
                lock(&core.host.mods)
                    .get(&m)
                    .and_then(|x| x.networks.iter().find(|y| y.id == n))
                    .and_then(|y| y.title.clone())
            }),
            _ => None,
        })
        .collect();
    let m = lock(&core.model);
    rows.iter()
        .zip(names)
        .map(|(r, n)| change_json(&m, r, n, versions))
        .collect()
}

fn parse_id(id: &str) -> Result<i64, ApiError> {
    id.strip_prefix("c_")
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| ApiError::not_found("change"))
}

async fn load(core: &Core, id: i64) -> Result<Option<Row>, ApiError> {
    Ok(core
        .db
        .call(move |dbs| {
            let r = dbs
                .home
                .query_row(&format!("{SELECT} WHERE c.id = ?1"), [id], read_row);
            Ok(r.ok().map(|mut r| {
                judge(&dbs.home, &mut r);
                r
            }))
        })
        .await?)
}

#[derive(Deserialize)]
struct ListQuery {
    subject: Option<String>,
    before: Option<String>,
    limit: Option<usize>,
}

async fn list(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Query(q): Query<ListQuery>,
) -> Result<Response, ApiError> {
    let limit = q.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
    let before = match &q.before {
        Some(b) => parse_id(b).map_err(|_| ApiError::invalid("/before", "a change's id"))?,
        None => i64::MAX,
    };
    let subject = q.subject.clone();
    let home = p.home.clone();
    // Rows in batches, so that rights hiding many cost a bounded read.
    let mut out: Vec<Row> = Vec::new();
    let mut cursor = before;
    let mut scanned = 0;
    let mut end = false;
    while out.len() <= limit && scanned < MAX_SCAN {
        let (s2, h2) = (subject.clone(), home.clone());
        let batch: Vec<Row> = core
            .db
            .call(move |dbs| {
                let sql = format!(
                    // text-spaces: meant
                    "{SELECT} WHERE c.id < ?1 AND (?2 IS NULL OR c.subject = ?2)
                     AND (c.home = ?3 OR (c.home IS NULL AND ?3 = '{FIRST_HOME}')) ORDER BY c.id DESC LIMIT 200"
                );
                let mut st = dbs.home.prepare(&sql).map_err(|e| e.to_string())?;
                let rows = st
                    .query_map(params![cursor, s2, h2], read_row)
                    .map_err(|e| e.to_string())?;
                Ok(rows.flatten().collect())
            })
            .await?;
        scanned += batch.len();
        end = batch.len() < 200;
        cursor = batch.last().map_or(cursor, |r| r.id);
        {
            let m = lock(&core.model);
            out.extend(batch.into_iter().filter(|r| may_see(&p, &m, r)));
        }
        if end {
            break;
        }
    }
    let more = out.len() > limit || !end;
    out.truncate(limit);
    let next = more.then(|| format!("c_{}", out.last().map_or(cursor, |r| r.id)));
    let rows = core
        .db
        .call(move |dbs| {
            for r in out.iter_mut() {
                judge(&dbs.home, r);
            }
            Ok(out)
        })
        .await?;
    let mut body = json!({ "entries": answers(&core, &rows, false) });
    if let Some(n) = next {
        body["next"] = json!(n);
    }
    Ok(axum::Json(body).into_response())
}

async fn one(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let n = parse_id(&id)?;
    let r = load(&core, n)
        .await?
        .ok_or_else(|| ApiError::not_found("change"))?;
    if !may_see(&p, &lock(&core.model), &r) {
        return Err(ApiError::not_found("change"));
    }
    let v = answers(&core, std::slice::from_ref(&r), true)
        .pop()
        .unwrap_or(Json::Null);
    Ok(axum::Json(v).into_response())
}

// ------------------------------------------------------------------ undo

/// What putting a version back takes.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// The request a person would send.
    Http(Method, String, Option<Json>),
    /// A removed place back with its id, which no request can give.
    RestorePlace(String, Json),
    /// A device linked to its hardware before a replacement (the change),
    /// and the new device back with its id, which no request can give.
    Unreplace(i64),
    /// Parts' energy settings back as a version had them, recorded as the
    /// change (`what`) of the subject: what only answers write no request
    /// gives (energy/roles_api.rs).
    Energy(
        String,
        String,
        Vec<(
            crate::energy::roles::PartRef,
            Option<crate::energy::roles::PartEnergy>,
        )>,
    ),
}

fn not_undoable(msg: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "not_undoable", msg)
}

/// The fields of `before` that differ from `after`, each `null` where
/// `before` has none and `after` has one.
fn differing(before: &Json, after: &Json, fields: &[&str]) -> Map<String, Json> {
    let mut out = Map::new();
    for f in fields {
        let (b, a) = (before.get(*f), after.get(*f));
        if b != a {
            out.insert((*f).to_owned(), b.cloned().unwrap_or(Json::Null));
        }
    }
    out
}

/// Where a layer of the home screen is saved, by its owner.
fn screen_path(owner: &str) -> Option<String> {
    use crate::screen::Owner;
    let enc = |s: &str| s.replace('/', "%2F");
    Some(match Owner::parse(owner)? {
        Owner::Home => "/system/screen".into(),
        Owner::Person(u) => format!("/people/{}/screen", enc(&u)),
        Owner::Group(g) => format!("/people/groups/{}/screen", enc(&g)),
        Owner::Panel(x) => format!("/panels/{}/screen", enc(&x)),
    })
}

/// The steps that put `before` back for a change of `kind` on `subject`.
fn inverse(
    what: &str,
    kind: &str,
    subject: &str,
    before: Option<Json>,
    after: Option<Json>,
) -> Result<Vec<Step>, ApiError> {
    let id = subject;
    let enc = |s: &str| s.replace('/', "%2F");
    let one = |m: Method, path: String, body: Option<Json>| Ok(vec![Step::Http(m, path, body)]);
    match (kind, before, after) {
        // Something added is removed.
        ("place", None, Some(_)) => one(Method::DELETE, format!("/places/{}", enc(id)), None),
        ("device", None, Some(_)) => one(Method::DELETE, format!("/devices/{}", enc(id)), None),
        ("person", None, Some(_)) => one(Method::DELETE, format!("/people/{}", enc(id)), None),
        ("group", None, Some(_)) => one(Method::DELETE, format!("/people/groups/{}", enc(id)), None),
        ("menu_preset", None, Some(_)) => one(Method::DELETE, format!("/menu/presets/{}", enc(id)), None),
        ("panel", None, Some(_)) => one(Method::DELETE, format!("/panels/{}", enc(id)), None),
        ("room_lighting", None, Some(_)) => one(Method::DELETE, format!("/room-lighting/{}", enc(id)), None),
        (k, None, Some(_)) if DOCS.contains(&k) => {
            one(Method::DELETE, format!("/automation/{k}s/{}", enc(id)), None)
        }
        ("screen", None, Some(_)) => match screen_path(id) {
            Some(path) if id != "home" => one(Method::DELETE, path, None),
            Some(path) => one(
                Method::PUT,
                path,
                Some(json!({ "format": crate::screen::FORMAT })),
            ),
            None => Err(not_undoable("not a screen")),
        },
        // Something removed comes back.
        ("place", Some(b), None) => Ok(vec![Step::RestorePlace(id.to_owned(), b)]),
        ("room_lighting", Some(b), _) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            one(
                Method::PUT,
                format!("/room-lighting/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        (k, Some(b), None) if DOCS.contains(&k) => one(Method::POST, format!("/automation/{k}s"), Some(b)),
        ("screen", Some(b), None) => match screen_path(id) {
            Some(path) => one(Method::PUT, path, Some(b)),
            None => Err(not_undoable("not a screen")),
        },
        // Something changed is changed back.
        ("place", Some(b), Some(a)) => {
            let mut body = differing(&b, &a, &["name", "parent", "order", "icon"]);
            if body.get("icon") == Some(&Json::Null) {
                body.insert("icon".into(), json!(""));
            }
            if body.get("parent") == Some(&Json::Null) {
                body.remove("parent");
            }
            one(
                Method::PATCH,
                format!("/places/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        ("device", Some(b), Some(a)) => {
            let mut body = differing(&b, &a, &["home", "name", "place", "kind", "hidden", "icon"]);
            for k in ["place", "icon"] {
                if body.get(k) == Some(&Json::Null) {
                    body.insert(k.into(), json!(""));
                }
            }
            // A version without a home is the first home's.
            if body.get("home") == Some(&Json::Null) {
                body.insert("home".into(), json!(FIRST_HOME));
            }
            let (bp, ap) = (&b["parts"], &a["parts"]);
            let mut parts = Map::new();
            let names = bp
                .as_object()
                .into_iter()
                .chain(ap.as_object())
                .flat_map(|o| o.keys().cloned())
                .collect::<std::collections::BTreeSet<_>>();
            // A part's energy settings go back through the core's own path,
            // what answers wrote included; the rest through the request.
            let mut energy = Vec::new();
            for n in names {
                let (mut was, now) = (
                    bp.get(&n).cloned().unwrap_or_else(|| json!({})),
                    ap.get(&n).cloned().unwrap_or_else(|| json!({})),
                );
                let (e_was, e_now) = (was["energy"].clone(), now["energy"].clone());
                if e_was != e_now {
                    let e = serde_json::from_value(e_was).ok().flatten();
                    energy.push((crate::energy::roles::PartRef::new(id, &n), e));
                }
                if let Some(o) = was.as_object_mut() {
                    o.remove("energy");
                }
                let mut now = now;
                if let Some(o) = now.as_object_mut() {
                    o.remove("energy");
                }
                if was != now {
                    // An estimate left out stays as it is: none before is null.
                    if let Some(o) = was.as_object_mut() {
                        o.entry("estimate").or_insert(Json::Null);
                    }
                    parts.insert(n.clone(), was);
                }
            }
            if !parts.is_empty() {
                body.insert("parts".into(), Json::Object(parts));
            }
            let mut steps = Vec::new();
            if !body.is_empty() || energy.is_empty() {
                steps.push(Step::Http(
                    Method::PATCH,
                    format!("/devices/{}", enc(id)),
                    Some(Json::Object(body)),
                ));
            }
            if !energy.is_empty() {
                steps.push(Step::Energy("device.changed".into(), id.to_owned(), energy));
            }
            Ok(steps)
        }
        ("energy_role", Some(b), Some(a)) => Ok(vec![Step::Energy(
            what.to_owned(),
            id.to_owned(),
            crate::energy::roles_api::put_back_of(&b, &a),
        )]),
        // Shared solar as it was, or off.
        ("energy_sharing", b, _) => one(
            Method::PUT,
            "/installation/energy-sharing".into(),
            Some(b.unwrap_or(Json::Null)),
        ),
        ("energy_settings", Some(b), Some(_)) => one(
            Method::PATCH,
            "/energy/roles".into(),
            Some(json!({
                "phases_apart": b["phases_apart"].as_bool().unwrap_or(false),
                "main_fuse": b.get("main_fuse").cloned().unwrap_or(Json::Null),
            })),
        ),
        ("helper", Some(b), Some(a)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            for k in a.as_object().into_iter().flat_map(|o| o.keys()) {
                if !body.contains_key(k) && k != "format" && k != "type" {
                    body.insert(k.clone(), Json::Null);
                }
            }
            one(
                Method::PATCH,
                format!("/devices/{}/helper", enc(id)),
                Some(Json::Object(body)),
            )
        }
        ("presence", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            body.remove("tracking_off_by");
            body.remove("on_map_off_by");
            one(
                Method::PUT,
                format!("/people/{}/presence", enc(id)),
                Some(Json::Object(body)),
            )
        }
        // The home's holiday areas and kinds as they were.
        ("holidays", Some(b), Some(_)) if !id.contains('/') => one(
            Method::PUT,
            "/holidays/settings/home".into(),
            Some(json!({ "areas": b["areas"], "kinds": b.get("kinds").cloned().unwrap_or(Json::Null) })),
        ),
        ("quiet_hours", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            one(Method::PUT, "/quiet-hours".into(), Some(Json::Object(body)))
        }
        // A home's energy budget and goal as they were; none, removed.
        ("energy_budget", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            if body.is_empty() {
                one(Method::DELETE, "/energy/budget".into(), None)
            } else {
                one(Method::PUT, "/energy/budget".into(), Some(Json::Object(body)))
            }
        }
        // The switch as it was; the home's energy data stays either way.
        ("energy", Some(b), Some(_)) => one(
            Method::PATCH,
            "/system".into(),
            Some(json!({ "energy_on": b["on"].as_bool().unwrap_or(false) })),
        ),
        // Undoing a turn-on turns chat off and keeps the file.
        ("chat", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            one(Method::PUT, "/chat".into(), Some(Json::Object(body)))
        }
        ("zones", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            one(Method::PUT, "/zones".into(), Some(Json::Object(body)))
        }
        ("adaptive_lighting", Some(b), Some(_)) => {
            let mut body = b.as_object().cloned().unwrap_or_default();
            body.remove("format");
            one(Method::PUT, "/adaptive-lighting".into(), Some(Json::Object(body)))
        }
        ("household", Some(b), Some(_)) => {
            // A version without the mode's settings had the defaults.
            let mode = b
                .get("home_mode")
                .cloned()
                .unwrap_or_else(|| json!({ "away_when_empty": true, "night_with_quiet_hours": true, "night_when_asleep": true }));
            let body = json!({ "activity": b["activity"], "holiday": b.get("holiday").cloned().unwrap_or(Json::Null), "home_mode_settings": mode });
            one(Method::PATCH, "/presence".into(), Some(body))
        }
        ("group", Some(b), Some(a)) => {
            // A ready-made group's name left out is its own: null puts it
            // back; a parent left out is the top, where null moves it.
            let body = differing(&b, &a, &["name", "rights", "role", "parent"]);
            one(
                Method::PATCH,
                format!("/people/groups/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        ("calendar", Some(b), Some(a)) => {
            // A calendar kept as a home calendar after its owner left stays one.
            if b.get("owner") != a.get("owner") {
                return Err(not_undoable("a calendar kept as a home calendar stays one"));
            }
            let mut body = differing(
                &b,
                &a,
                &[
                    "soon", "colour", "people", "levels", "grants", "mark", "trusted", "edit", "every", "ai",
                    "speakers", "package",
                ],
            );
            // Its own colour, levels and interval left out before were the
            // defaults, which null puts back; no people and no grants are
            // empty ones.
            if body.get("people") == Some(&Json::Null) {
                body.insert("people".into(), json!([]));
            }
            if body.get("grants") == Some(&Json::Null) {
                body.insert("grants".into(), json!({}));
            }
            one(
                Method::PATCH,
                format!("/calendars/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        // A home's calendar settings; none before were the defaults.
        ("calendar_settings", b, Some(_)) => one(
            Method::PATCH,
            "/calendar/settings".into(),
            Some(json!({
                "personal_level": b
                    .as_ref()
                    .and_then(|b| b.get("personal_level"))
                    .cloned()
                    .unwrap_or_else(|| json!(crate::calendar::Level::Busy.as_str())),
            })),
        ),
        ("panel", Some(b), Some(a)) => {
            let body = differing(&b, &a, &["name", "start", "page", "calendar", "clock", "photos"]);
            one(
                Method::PATCH,
                format!("/panels/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        ("menu_preset", Some(b), Some(a)) => {
            let body = differing(
                &b,
                &a,
                &["name", "menu", "settings", "home_screen", "groups", "people"],
            );
            one(
                Method::PATCH,
                format!("/menu/presets/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        // What a home's menus left out for everyone, and what was turned on
        // and off for one person there: both lists as they were.
        ("menu_everyone", Some(b), Some(_)) => one(
            Method::PUT,
            "/menu/everyone".into(),
            Some(json!({ "hidden": b.get("hidden").cloned().unwrap_or_else(|| json!([])) })),
        ),
        ("menu_person", Some(b), Some(_)) => {
            let Some((_, person)) = id.split_once('/') else {
                return Err(not_undoable("not a person's menu"));
            };
            one(
                Method::PUT,
                format!("/menu/people/{}", enc(person)),
                Some(json!({
                    "shown": b.get("shown").cloned().unwrap_or_else(|| json!([])),
                    "hidden": b.get("hidden").cloned().unwrap_or_else(|| json!([])),
                })),
            )
        }
        ("person", Some(b), Some(a)) => {
            let body = differing(&b, &a, &["name", "kids_name", "rights", "colour", "groups"]);
            one(
                Method::PATCH,
                format!("/people/{}", enc(id)),
                Some(Json::Object(body)),
            )
        }
        ("system", Some(b), Some(a)) => {
            let mut body = differing(
                &b,
                &a,
                &[
                    "name",
                    "time_zone",
                    "location",
                    "units",
                    "behind_web_server",
                    "own_page",
                ],
            );
            if body.get("behind_web_server") == Some(&Json::Null) {
                body.insert("behind_web_server".into(), json!(false));
            }
            if body.get("location") == Some(&Json::Null) {
                return Err(not_undoable("the home's location can be changed, not taken away"));
            }
            if body.get("units") == Some(&Json::Null) {
                body.insert("units".into(), json!({ "temperature": "celsius" }));
            }
            one(Method::PATCH, "/system".into(), Some(Json::Object(body)))
        }
        // A home's tariffs as they were; none of its own before, the
        // installation's default again. The first home's are the default:
        // changed, never taken away.
        ("tariffs", Some(b), _) => one(
            Method::PUT,
            "/energy/tariffs".into(),
            Some(json!({ "currency": b["currency"], "media": b["media"] })),
        ),
        ("tariffs", None, Some(_)) if id != FIRST_HOME => one(Method::DELETE, "/energy/tariffs".into(), None),
        ("tariffs", None, Some(_)) => Err(not_undoable(
            "the first home's tariffs are the installation's default: they are changed, not taken away",
        )),
        // What a home's own was; left out, the installation's.
        ("home", Some(b), Some(_)) => one(
            Method::PATCH,
            format!("/installation/homes/{}", enc(id)),
            Some(json!({
                "time_zone": b.get("time_zone").cloned().unwrap_or(Json::Null),
                "location": b.get("location").cloned().unwrap_or(Json::Null),
            })),
        ),
        // A network's subject is its place in the address already.
        ("network", Some(b), Some(_)) => {
            let Some((m, n)) = id.split_once('/') else {
                return Err(not_undoable("not a network"));
            };
            one(
                Method::PATCH,
                format!("/modules/{m}/networks/{n}"),
                Some(json!({ "homes": b.get("homes").cloned().unwrap_or(Json::Null) })),
            )
        }
        // A radio's subject is its place in the address already.
        ("radio", Some(b), Some(_)) => {
            let mut parts = id.splitn(3, '/');
            let (Some(m), Some(n), Some(r)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(not_undoable("not a radio"));
            };
            one(
                Method::PATCH,
                format!("/modules/{m}/networks/{n}/radios/{r}"),
                Some(json!({ "place": b.get("place").cloned().unwrap_or_else(|| json!("")) })),
            )
        }
        ("module", Some(b), Some(_)) => one(
            Method::PATCH,
            format!("/modules/{}", enc(id)),
            Some(json!({ "enabled": b["enabled"].as_bool().unwrap_or(false) })),
        ),
        ("screen", Some(b), Some(_)) => match screen_path(id) {
            Some(path) => one(Method::PUT, path, Some(b)),
            None => Err(not_undoable("not a screen")),
        },
        (k, Some(b), Some(_)) if DOCS.contains(&k) => {
            one(Method::PUT, format!("/automation/{k}s/{}", enc(id)), Some(b))
        }
        _ => Err(not_undoable(&format!("{what} is not undone"))),
    }
}

/// The program's one service, as the listener serves it (`crate::app`),
/// which every request carries behind a pointer: an undo sends its steps
/// through a clone of it, as Remote Link's visitors are served by one, and
/// builds no router of its own.
#[derive(Clone)]
pub struct Api {
    service: Arc<tower::util::BoxCloneSyncService<Request, Response, std::convert::Infallible>>,
    /// Whether the undo is one of the core's own that make the demo's home:
    /// so are its steps then.
    maker: Option<crate::demo::TheMaker>,
}

impl Api {
    /// The service `s`, for the requests it serves to carry.
    pub fn of<S>(s: S) -> Api
    where
        S: tower::Service<Request, Response = Response, Error = std::convert::Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        S::Future: Send + 'static,
    {
        Api {
            service: Arc::new(tower::util::BoxCloneSyncService::new(s)),
            maker: None,
        }
    }
}

/// Sends a request to the API as the person who asked for the undo, from
/// the address they asked from, through the program's service.
async fn dispatch(
    api: &Api,
    headers: &HeaderMap,
    peer: Option<std::net::IpAddr>,
    home: &str,
    method: Method,
    path: &str,
    body: Option<Json>,
) -> Response {
    // In the home the change was made in.
    let mut b = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .extension(crate::installation::InHome(home.to_owned()));
    if let Some(maker) = api.maker {
        b = b.extension(maker);
    }
    if let Some(ip) = peer {
        b = b.extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(ip, 0)));
    }
    for h in [
        header::COOKIE,
        header::AUTHORIZATION,
        header::ACCEPT_LANGUAGE,
        HeaderName::from_static("x-requested-with"),
    ] {
        for v in headers.get_all(&h) {
            b = b.header(&h, v.clone());
        }
    }
    let req = match body {
        Some(j) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(AxBody::from(j.to_string())),
        None => b.body(AxBody::empty()),
    };
    let Ok(req) = req else {
        return ApiError::internal("the undo's request could not be made").into_response();
    };
    match tower::ServiceExt::oneshot((*api.service).clone(), req).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

/// Puts a removed place back with its id, in the place it was in, with the
/// checks of adding one.
async fn restore_place(core: &Arc<Core>, p: &Principal, id: &str, doc: &Json) -> Result<(), ApiError> {
    let name = doc["name"].as_str().unwrap_or_default().trim().to_owned();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::invalid(
            "/name",
            "a name of 1 to 60 characters is needed",
        ));
    }
    let kind = doc["type"].as_str().unwrap_or_default().to_owned();
    if !["floor", "room", "zone"].contains(&kind.as_str()) {
        return Err(not_undoable("only a floor, a room or a zone comes back"));
    }
    let parent = doc["parent"].as_str().unwrap_or_default().to_owned();
    {
        let m = lock(&core.model);
        if m.places.contains_key(id) {
            return Err(ApiError::conflict("a place with this id exists"));
        }
        if !p.has_place(&m, &parent) {
            return Err(ApiError::invalid("/parent", "the place it was in is gone"));
        }
        if p.place_right(&m, &parent) < Right::Configure {
            return Err(ApiError::forbidden("you may not change this place"));
        }
    }
    let place = Place {
        id: id.to_owned(),
        name,
        kind,
        parent: Some(parent),
        order: doc["order"].as_i64().unwrap_or(0),
        icon: doc["icon"].as_str().map(str::to_owned),
        home: p.home.clone(),
    };
    let (pl, by) = (place.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord, icon) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![pl.id, pl.name, pl.kind, pl.parent, pl.order, pl.icon],
                )
                .map_err(|e| e.to_string())?;
            record(&dbs.home, Some(&by), "place.added", &pl.id, None)
        })
        .await?;
    let j = place.json();
    lock(&core.model).places.insert(id.to_owned(), place);
    core.bus.send(Topic::Places { home: p.home.clone() }, json!([j]));
    core.recheck_automation();
    Ok(())
}

/// Runs an undo's steps; its requests go to `home`.
#[allow(clippy::too_many_arguments)]
async fn run_steps(
    core: &Arc<Core>,
    api: &Api,
    p: &Principal,
    headers: &HeaderMap,
    peer: Option<std::net::IpAddr>,
    home: &str,
    steps: Vec<Step>,
) -> Result<(), Box<Response>> {
    for s in steps {
        match s {
            Step::Http(method, path, body) => {
                let r = dispatch(api, headers, peer, home, method, &path, body).await;
                if !r.status().is_success() {
                    return Err(Box::new(r));
                }
            }
            Step::RestorePlace(id, doc) => restore_place(core, p, &id, &doc)
                .await
                .map_err(|e| Box::new(e.into_response()))?,
            Step::Unreplace(change) => crate::replace::unreplace(core, p, change)
                .await
                .map_err(|e| Box::new(e.into_response()))?,
            Step::Energy(what, subject, entries) => {
                crate::energy::roles_api::put_back(core, p, &what, &subject, entries)
                    .await
                    .map_err(|e| Box::new(e.into_response()))?
            }
        }
    }
    Ok(())
}

/// An undo's steps applied to a copy first: a device's `PATCH` step's
/// version (what the energy check rests on: the device's home and kind, its
/// parts' kinds and estimates) on a copy of the device, then the energy
/// step checked whole on it (the rights of what it changes, the parts it
/// rests on, its roles' fit, the device tree). Only when every step holds
/// is the undo made; the copy is in the model only for the check, under its
/// lock, and the device as it was is back before the lock is let go.
fn precheck(core: &Core, p: &Principal, steps: &[Step]) -> Result<(), ApiError> {
    let mut m = lock(&core.model);
    let mut kept: Vec<crate::model::DeviceRec> = Vec::new();
    let mut held = Ok(());
    for s in steps {
        match s {
            Step::Http(Method::PATCH, path, Some(body)) => {
                let Some(id) = path.strip_prefix("/devices/").map(|x| x.replace("%2F", "/")) else {
                    continue;
                };
                if let Some(d) = m.devices.get_mut(&id) {
                    kept.push(d.clone());
                    patched(d, body);
                }
            }
            Step::Energy(_, _, entries) => {
                held = crate::energy::roles_api::check_put_back(&m, p, entries);
                if held.is_err() {
                    break;
                }
            }
            _ => {}
        }
    }
    for d in kept.into_iter().rev() {
        m.devices.insert(d.id.clone(), d);
    }
    held
}

/// A device as a `PATCH` would leave it, of what an energy check rests on:
/// its home, its kind, its parts' kinds and estimates.
fn patched(d: &mut crate::model::DeviceRec, body: &Json) {
    if let Some(h) = body["home"].as_str() {
        d.home = h.to_owned();
    }
    if let Some(k) = body["kind"].as_str() {
        d.kind = k.to_owned();
    }
    let Some(parts) = body["parts"].as_object() else {
        return;
    };
    for (name, v) in parts {
        if let Some(k) = v.get("kind") {
            d.parts.entry(name.clone()).or_default().kind = k.as_str().map(str::to_owned);
        }
        if let Some(e) = v.get("estimate") {
            let estimate = if e.is_null() {
                None
            } else {
                crate::energy::check_estimate(d, name, e).ok().flatten()
            };
            d.parts.entry(name.clone()).or_default().estimate = estimate;
        }
    }
}

async fn undo(
    State(core): State<Arc<Core>>,
    api: Option<axum::Extension<Api>>,
    maker: Option<axum::Extension<crate::demo::TheMaker>>,
    headers: HeaderMap,
    crate::api::Peer(peer): crate::api::Peer,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let Some(axum::Extension(mut api)) = api else {
        return Err(ApiError::internal(
            "the undo is served only by the program's service",
        ));
    };
    api.maker = maker.map(|m| m.0);
    let n = parse_id(&id)?;
    let r = load(&core, n)
        .await?
        .ok_or_else(|| ApiError::not_found("change"))?;
    if !may_see(&p, &lock(&core.model), &r) {
        return Err(ApiError::not_found("change"));
    }
    match r.undo {
        "possible" => {}
        "changed_since" => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "changed_since",
                "it was changed again since; undo the later change first",
            ));
        }
        "not_kept" => return Err(not_undoable("its versions are no longer kept")),
        _ => return Err(not_undoable("this change is not undone")),
    }
    let kind = r
        .kind()
        .ok_or_else(|| not_undoable("this change is not undone"))?;
    let steps = if kind == "hardware" {
        // A replacement is undone from what it kept; its undo is undone by
        // replacing again, as a person would.
        match crate::replace::undo_plan(&core, r.id, r.undoes).await? {
            crate::replace::UndoPlan::Unreplace(c) => vec![Step::Unreplace(c)],
            crate::replace::UndoPlan::Again { path, body } => {
                vec![Step::Http(Method::POST, path, Some(body))]
            }
        }
    } else {
        inverse(
            &what_of(&r.what),
            kind,
            &subject_of(&r),
            r.before_version(),
            r.after_version(),
        )?
    };
    // A device's change is put back in the home the device is in now: a
    // device moved to another home is moved back from there.
    let target = match kind {
        "device" | "helper" | "hardware" => lock(&core.model).device_home(&subject_of(&r)).map(str::to_owned),
        _ => None,
    }
    .unwrap_or_else(|| p.home.clone());
    // Every step's rights first: an undo is made whole or not at all.
    precheck(&core, &p, &steps)?;
    let ctx = Ctx::new(Some(p.person.clone()), Some(n), Some(p.home.clone()));
    let outer = task_ctx();
    let done = CTX
        .scope(ctx.clone(), async {
            let r = run_steps(&core, &api, &p, &headers, peer, &target, steps).await;
            // Writes the steps queued without waiting (a device removed) are done first.
            let _ = core.db.call(|_| Ok(())).await;
            r
        })
        .await;
    // The request that asked for the undo made these changes.
    if let Some(outer) = outer {
        for (c, u) in ctx.recorded() {
            outer.push(c, u);
        }
    }
    if let Err(resp) = done {
        return Ok(*resp);
    }
    let made = ctx.recorded().last().map_or(n, |x| x.0);
    let r = load(&core, made)
        .await?
        .ok_or_else(|| ApiError::internal("the undo was not recorded"))?;
    let v = answers(&core, std::slice::from_ref(&r), true)
        .pop()
        .unwrap_or(Json::Null);
    Ok(axum::Json(v).into_response())
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/changes", get(list))
        .route("/changes/{id}", get(one))
        .route("/changes/{id}/undo", post(undo))
}

#[cfg(test)]
mod tests;
