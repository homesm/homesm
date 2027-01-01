//! Wall panels known to the hub (docs/contracts/api.md, "Wall panels"): a
//! browser on a wall made a panel by an administrator, with a name, the
//! screen it starts on (the home screen, a page, the Plan page, the
//! Calendar tab as a family board, the Energy page), whether a
//! clock shows while nobody touches it, with the home's photos behind it
//! ([`crate::panel_photos`]) or not, and a PIN that leaves panel mode on
//! that browser. Each has a layer of the home screen of its own,
//! `panel:<id>` ([`crate::screens`]).
//!
//! The PIN is 4 to 8 digits, kept hashed as passwords are (`panel.pin`);
//! five wrong ones in a row and the panel takes none for a minute. It
//! leaves panel mode only: it signs no one in and gives no right, and
//! holding the lock and signing in always works, PIN or not.
//!
//! The browser keeps which panel it is; the hub keeps the panel. Nothing
//! here runs per view: a panel reads itself and its layers once a page
//! load, and again when the topic `screens` says one changed.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use homesm_base::time::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, Principal, R, St, created, no_content, ok};
use crate::core::{Core, lock};
use crate::model::Model;

/// Panels in a home at most.
pub const MAX_PANELS: usize = 20;
/// A panel's name at most, in characters.
pub const MAX_NAME: usize = 40;
/// The PIN's digits.
pub const PIN_MIN: usize = 4;
pub const PIN_MAX: usize = 8;
/// Wrong PINs in a row before the panel waits.
pub const PIN_TRIES: u32 = 5;
/// How long it waits then.
pub const PIN_WAIT_MS: i64 = 60_000;
/// What a panel starts on.
const STARTS: [&str; 5] = ["home", "page", "plan", "calendar", "energy"];
/// The days a family board shows at most: today and 6 after it.
pub const BOARD_DAYS: u64 = 7;
/// A set of calendars' id (`/calendar/view`), at most.
const SET_ID: usize = 32;

/// With `start` calendar: the family board's options, each as the panel's
/// person's view has it when left out (7 days, today's chores beside them,
/// their last set).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Board {
    pub days: Option<u64>,
    pub chores: Option<bool>,
    pub set: Option<String>,
    /// The events' reminders shown on the board as they fall due.
    pub reminders: Option<bool>,
    /// `board` (the family board, when left out) or `kids` (the Kids view).
    pub view: Option<String>,
}

impl Board {
    fn json(&self) -> Json {
        let mut v = json!({});
        if let Some(d) = self.days {
            v["days"] = json!(d);
        }
        if let Some(c) = self.chores {
            v["chores"] = json!(c);
        }
        if let Some(s) = &self.set {
            v["set"] = json!(s);
        }
        if let Some(r) = self.reminders {
            v["reminders"] = json!(r);
        }
        if let Some(x) = &self.view {
            v["view"] = json!(x);
        }
        v
    }

    /// The options as given, or the field that does not fit.
    fn read(v: &Json) -> Result<Board, ApiError> {
        let Some(o) = v.as_object() else {
            return Err(ApiError::invalid("/calendar", "the family board's options"));
        };
        if let Some(k) = o
            .keys()
            .find(|k| !["days", "chores", "set", "reminders", "view"].contains(&k.as_str()))
        {
            return Err(ApiError::invalid(
                format!("/calendar/{k}"),
                "not part of the family board's options",
            ));
        }
        let days = match o.get("days") {
            None => None,
            Some(d) => match d.as_u64() {
                Some(n) if (1..=BOARD_DAYS).contains(&n) => Some(n),
                _ => {
                    return Err(ApiError::invalid(
                        "/calendar/days",
                        format!("1 to {BOARD_DAYS} days"),
                    ));
                }
            },
        };
        let chores = match o.get("chores") {
            None => None,
            Some(c) => match c.as_bool() {
                Some(b) => Some(b),
                None => return Err(ApiError::invalid("/calendar/chores", "true or false")),
            },
        };
        let set = match o.get("set") {
            None => None,
            Some(x) => match x.as_str() {
                Some(id)
                    if (1..=SET_ID).contains(&id.len())
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
                {
                    Some(id.to_owned())
                }
                _ => return Err(ApiError::invalid("/calendar/set", "a set's id")),
            },
        };
        let reminders = match o.get("reminders") {
            None => None,
            Some(c) => match c.as_bool() {
                Some(b) => Some(b),
                None => return Err(ApiError::invalid("/calendar/reminders", "true or false")),
            },
        };
        let view = match o.get("view") {
            None => None,
            Some(x) => match x.as_str() {
                Some(v @ ("board" | "kids")) => Some(v.to_owned()),
                _ => return Err(ApiError::invalid("/calendar/view", "board or kids")),
            },
        };
        Ok(Board {
            days,
            chores,
            set,
            reminders,
            view,
        })
    }
}

/// A wall panel as the hub keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub id: String,
    pub home: String,
    pub name: String,
    /// `home`, `page` (with `page`), `plan`, `calendar` (with `calendar`) or `energy`.
    pub start: String,
    pub page: Option<String>,
    /// With `start` calendar: the family board's options.
    pub calendar: Option<Board>,
    /// Whether a clock shows while nobody touches it.
    pub clock: bool,
    /// Whether the home's photos show behind the clock.
    pub photos: bool,
    /// Whether it has a PIN.
    pub pin: bool,
    pub made: i64,
    /// The person of its own it is signed in as ("Kitchen panel"), when an
    /// administrator names one: no event or item is for them.
    pub person: Option<String>,
}

impl Panel {
    /// As the API's `Panel`.
    pub fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "name": self.name, "start": self.start, "clock": self.clock,
            "photos": self.photos, "pin": self.pin,
        });
        if let Some(p) = &self.page {
            v["page"] = json!(p);
        }
        if let Some(b) = &self.calendar {
            v["calendar"] = b.json();
        }
        if let Some(p) = &self.person {
            v["person"] = json!(p);
        }
        v
    }

    /// As it is stored and kept in the record of changes: never the PIN.
    fn doc(&self) -> Json {
        let mut v = json!({
            "format": crate::changes::FORMAT, "name": self.name, "start": self.start, "clock": self.clock,
            "photos": self.photos,
        });
        if let Some(p) = &self.page {
            v["page"] = json!(p);
        }
        if let Some(b) = &self.calendar {
            v["calendar"] = b.json();
        }
        if let Some(p) = &self.person {
            v["person"] = json!(p);
        }
        v
    }

    /// A panel from its document as it is kept or brought in with a home:
    /// what does not fit is as a new panel has it; no PIN.
    pub fn from_doc(id: &str, home: &str, v: &Json, made: i64) -> Panel {
        let mut x = Panel::from_value(id.to_owned(), home.to_owned(), v, false, made);
        let name: String = x.name.trim().chars().take(MAX_NAME).collect();
        x.name = if name.is_empty() { id.to_owned() } else { name };
        if check_start(&x.start, x.page.as_deref()).is_err() {
            (x.start, x.page) = ("home".into(), None);
        }
        x
    }

    fn from_row(id: String, home: String, doc: &str, pin: bool, made: i64) -> Panel {
        let v: Json = serde_json::from_str(doc).unwrap_or(Json::Null);
        Panel::from_value(id, home, &v, pin, made)
    }

    fn from_value(id: String, home: String, v: &Json, pin: bool, made: i64) -> Panel {
        let start = v["start"]
            .as_str()
            .filter(|s| STARTS.contains(s))
            .unwrap_or("home")
            .to_owned();
        Panel {
            id,
            home,
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            page: v["page"].as_str().filter(|_| start == "page").map(str::to_owned),
            // A board's options that do not fit are as a new board has them.
            calendar: (start == "calendar").then(|| Board::read(&v["calendar"]).unwrap_or_default()),
            start,
            clock: v["clock"].as_bool().unwrap_or(true),
            photos: v["photos"].as_bool().unwrap_or(true),
            pin,
            made,
            person: v["person"]
                .as_str()
                .filter(|p| p.starts_with("u_") && p.len() <= 64)
                .map(str::to_owned),
        }
    }
}

// ------------------------------------------------------------------ storage

const COLUMNS: &str = "id, home, doc, pin IS NOT NULL, made";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Panel> {
    Ok(Panel::from_row(
        r.get(0)?,
        r.get(1)?,
        &r.get::<_, String>(2)?,
        r.get(3)?,
        r.get(4)?,
    ))
}

/// A home's panels, in the order they were made.
pub fn of_home(conn: &Connection, home: &str) -> Result<Vec<Panel>, String> {
    let mut st = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM panel WHERE home = ?1 ORDER BY made, id"
        ))
        .map_err(|e| e.to_string())?;
    let rows = st.query_map([home], row).map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

/// One panel, of any home.
pub fn read(conn: &Connection, id: &str) -> Result<Option<Panel>, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM panel WHERE id = ?1"), [id], row)
        .optional()
        .map_err(|e| e.to_string())
}

/// Writes a panel's name, start (with its page or board), clock and photos;
/// its PIN stays as it is.
pub fn write(conn: &Connection, x: &Panel) -> Result<(), String> {
    conn.execute(
        "INSERT INTO panel (id, home, doc, pin, made) VALUES (?1, ?2, ?3, NULL, ?4)
         ON CONFLICT(id) DO UPDATE SET doc = ?3",
        params![x.id, x.home, x.doc().to_string(), x.made],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A panel as one version for the record of changes; `None` when it does
/// not exist.
pub fn snap(conn: &Connection, id: &str) -> Option<Json> {
    read(conn, id).ok().flatten().map(|x| x.doc())
}

// ------------------------------------------------------------------ checks

fn check_name(s: &str) -> Result<String, ApiError> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > MAX_NAME {
        return Err(ApiError::invalid(
            "/name",
            format!("a name of 1 to {MAX_NAME} characters is needed"),
        ));
    }
    Ok(t.to_owned())
}

/// What it starts on: `page` with a page's id (one of the home screen's, so
/// 1 to 32 small letters, digits or `_`), else none.
fn check_start(start: &str, page: Option<&str>) -> Result<Option<String>, ApiError> {
    if !STARTS.contains(&start) {
        return Err(ApiError::invalid(
            "/start",
            format!("one of {}", STARTS.join(", ")),
        ));
    }
    match (start, page) {
        ("page", Some(p))
            if (1..=32).contains(&p.len())
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
        {
            Ok(Some(p.to_owned()))
        }
        ("page", _) => Err(ApiError::invalid(
            "/page",
            "a page's id is needed to start on a page",
        )),
        (_, Some(_)) => Err(ApiError::invalid("/page", "only when it starts on a page")),
        _ => Ok(None),
    }
}

/// A family board's options: only when it starts on the calendar, where
/// none given is the board as the panel's person's view has it.
fn check_board(start: &str, board: Option<&Json>) -> Result<Option<Board>, ApiError> {
    match (start, board) {
        ("calendar", Some(v)) => Board::read(v).map(Some),
        ("calendar", None) => Ok(Some(Board::default())),
        (_, Some(_)) => Err(ApiError::invalid(
            "/calendar",
            "only when it starts on the calendar",
        )),
        _ => Ok(None),
    }
}

fn check_pin(pin: &str) -> Result<(), ApiError> {
    if (PIN_MIN..=PIN_MAX).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(ApiError::invalid(
            "/pin",
            format!("{PIN_MIN} to {PIN_MAX} digits"),
        ))
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/panels", get(list).post(add))
        .route("/panels/{id}", get(one).patch(change).delete(remove))
        .route("/panels/{id}/pin", put(set_pin).delete(drop_pin))
        .route("/panels/{id}/leave", post(leave))
}

/// A panel of the request's home.
pub async fn find(core: &Core, p: &Principal, id: &str) -> Result<Panel, ApiError> {
    let id2 = id.to_owned();
    let x = core.db.call(move |dbs| read(&dbs.home, &id2)).await?;
    x.filter(|x| x.home == p.home)
        .ok_or_else(|| ApiError::not_found("panel"))
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    p.need_admin()?;
    let home = p.home.clone();
    let list = core.db.call(move |dbs| of_home(&dbs.home, &home)).await?;
    ok(json!(list.iter().map(Panel::json).collect::<Vec<_>>()))
}

/// Anyone of the home reads a panel: the browser that is one reads what it
/// starts on, whoever is signed in there.
async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    ok(find(&core, &p, &id).await?.json())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelNew {
    name: String,
    #[serde(default)]
    start: Option<String>,
    #[serde(default)]
    page: Option<String>,
    #[serde(default)]
    calendar: Option<Json>,
    #[serde(default)]
    clock: Option<bool>,
    #[serde(default)]
    photos: Option<bool>,
    #[serde(default)]
    person: Option<String>,
}

/// A panel's person: one of the home's people.
fn check_person(core: &Core, home: &str, person: Option<&str>) -> Result<(), ApiError> {
    match person {
        Some(p) if !crate::calendars::edit::of_home(&lock(&core.model), home, p) => {
            Err(ApiError::invalid("/person", "a person of this home"))
        }
        _ => Ok(()),
    }
}

/// The people a home's panels are signed in as (`Person.panel`).
pub async fn people_of(core: &Core, home: &str) -> Vec<String> {
    let home = home.to_owned();
    core.db
        .call(move |dbs| of_home(&dbs.home, &home))
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|x| x.person)
        .collect()
}

/// The people the panels are signed in as, read once at start.
pub fn load(conn: &Connection, m: &mut Model) -> rusqlite::Result<()> {
    let mut st = conn.prepare(&format!("SELECT {COLUMNS} FROM panel"))?;
    let rows = st.query_map([], row)?;
    m.panel_people = rows.flatten().filter_map(|x| Some((x.home, x.person?))).collect();
    Ok(())
}

/// A home's panels changed: the people they are signed in as, again.
async fn people_changed(core: &Core, home: &str) {
    let now = people_of(core, home).await;
    let mut m = lock(&core.model);
    m.panel_people.retain(|(h, _)| h != home);
    m.panel_people
        .extend(now.into_iter().map(|p| (home.to_owned(), p)));
}

async fn add(State(core): St, Auth(p): Auth, Body(b): Body<PanelNew>) -> R {
    p.need_admin()?;
    let name = check_name(&b.name)?;
    let start = b.start.unwrap_or_else(|| "home".into());
    let page = check_start(&start, b.page.as_deref())?;
    let calendar = check_board(&start, b.calendar.as_ref())?;
    check_person(&core, &p.home, b.person.as_deref())?;
    let person = b.person.clone();
    let (home, by) = (p.home.clone(), p.person.clone());
    let x = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let n: i64 = tx
                .query_row("SELECT count(*) FROM panel WHERE home = ?1", [&home], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())?;
            if n as usize >= MAX_PANELS {
                return Ok(None);
            }
            let slug = homesm_base::ids::slug(&name, 30);
            let base = if slug.is_empty() {
                homesm_base::ids::new("pn_")
            } else {
                format!("pn_{slug}")
            };
            let taken = |id: &str| read(&tx, id).ok().flatten().is_some();
            let id = crate::moving::free_id(&base, taken, "pn_", true);
            let x = Panel {
                id,
                home,
                name,
                start,
                page,
                calendar,
                clock: b.clock.unwrap_or(true),
                photos: b.photos.unwrap_or(true),
                pin: false,
                made: now_ms(),
                person,
            };
            write(&tx, &x)?;
            crate::changes::record(&tx, Some(&by), "panel.added", &x.id, None)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(Some(x))
        })
        .await?;
    let Some(x) = x else {
        return Err(ApiError::limit_reached(
            Limit::Panels,
            format!("a home has at most {MAX_PANELS} wall panels"),
        ));
    };
    people_changed(&core, &x.home).await;
    crate::screens::changed(&core, &x.home, &format!("panel:{}", x.id));
    created(x.json())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelChange {
    name: Option<String>,
    start: Option<String>,
    #[serde(default, deserialize_with = "crate::groups::some_or_null")]
    page: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::groups::some_or_null")]
    calendar: Option<Option<Json>>,
    clock: Option<bool>,
    photos: Option<bool>,
    #[serde(default, deserialize_with = "crate::groups::some_or_null")]
    person: Option<Option<String>>,
}

async fn change(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<PanelChange>) -> R {
    p.need_admin()?;
    let mut x = find(&core, &p, &id).await?;
    if let Some(n) = &b.name {
        x.name = check_name(n)?;
    }
    if let Some(s) = &b.start {
        x.start = s.clone();
    }
    let page = match &b.page {
        Some(p) => p.clone(),
        None if x.start == "page" => x.page.clone(),
        None => None,
    };
    x.page = check_start(&x.start, page.as_deref())?;
    // The board's options: those given, else those it had while it stays on
    // the calendar; null or another start takes them away.
    let board = match &b.calendar {
        Some(c) => c.clone(),
        None if x.start == "calendar" => x.calendar.as_ref().map(Board::json),
        None => None,
    };
    x.calendar = check_board(&x.start, board.as_ref())?;
    if let Some(c) = b.clock {
        x.clock = c;
    }
    if let Some(c) = b.photos {
        x.photos = c;
    }
    if let Some(who) = &b.person {
        check_person(&core, &p.home, who.as_deref())?;
        x.person = who.clone();
    }
    let (row, by) = (x.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &row.id);
            write(&tx, &row)?;
            crate::changes::record(&tx, Some(&by), "panel.changed", &row.id, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    people_changed(&core, &x.home).await;
    crate::screens::changed(&core, &x.home, &format!("panel:{}", x.id));
    ok(x.json())
}

/// Removes a panel with its layer of the home screen. A browser that was
/// it stays a wall panel of its own, as one made in the browser alone.
async fn remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    let x = find(&core, &p, &id).await?;
    let (pid, home, by) = (x.id.clone(), x.home.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &pid);
            tx.execute(
                "DELETE FROM screen WHERE home = ?1 AND owner = ?2",
                params![home, format!("panel:{pid}")],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM panel WHERE id = ?1", [&pid])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&tx, Some(&by), "panel.removed", &pid, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.panel_tries).remove(&x.id);
    people_changed(&core, &x.home).await;
    crate::screens::changed(&core, &x.home, &format!("panel:{}", x.id));
    no_content()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinIn {
    pin: String,
}

/// Gives a panel a PIN, or a new one. Kept in the record of changes as a
/// password is: that it changed, never what it is, and not undone.
async fn set_pin(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<PinIn>) -> R {
    p.need_admin()?;
    check_pin(&b.pin)?;
    let x = find(&core, &p, &id).await?;
    let hash = crate::api::password_turn(&core, crate::access::Asker::Person(p.person.clone()))
        .await?
        .hash(&b.pin)
        .await?;
    write_pin(&core, &p, &x, Some(hash)).await?;
    no_content()
}

async fn drop_pin(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    let x = find(&core, &p, &id).await?;
    write_pin(&core, &p, &x, None).await?;
    no_content()
}

async fn write_pin(core: &Arc<Core>, p: &Principal, x: &Panel, hash: Option<String>) -> Result<(), ApiError> {
    let (pid, by) = (x.id.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let before = snap(&dbs.home, &pid);
            dbs.home
                .execute("UPDATE panel SET pin = ?2 WHERE id = ?1", params![pid, hash])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), "panel.pin_changed", &pid, before)
        })
        .await?;
    lock(&core.panel_tries).remove(&x.id);
    crate::screens::changed(core, &x.home, &format!("panel:{}", x.id));
    Ok(())
}

/// Whether `pin` leaves the panel: 204 when it does. It signs no one in and
/// gives no right; five wrong ones in a row and the panel waits a minute.
async fn leave(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<PinIn>) -> R {
    let x = find(&core, &p, &id).await?;
    let open = || {
        let now = now_ms();
        match lock(&core.panel_tries).get(&x.id).copied() {
            Some((n, last)) if n >= PIN_TRIES && now - last < PIN_WAIT_MS => {
                Err(wait(PIN_WAIT_MS - (now - last)))
            }
            _ => Ok(()),
        }
    };
    open()?;
    // Looked at again once it is its turn: those ahead may have failed.
    let turn = crate::api::password_turn(&core, crate::access::Asker::Person(p.person.clone())).await?;
    open()?;
    let pid = x.id.clone();
    let stored: Option<String> = core
        .db
        .call(move |dbs| {
            dbs.home
                .query_row("SELECT pin FROM panel WHERE id = ?1", [&pid], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await?;
    let Some(stored) = stored else {
        return Err(ApiError::conflict("this panel has no PIN"));
    };
    let right = check_pin(&b.pin).is_ok() && turn.verify(&b.pin, stored).await;
    let now = now_ms();
    let mut tries = lock(&core.panel_tries);
    if right {
        tries.remove(&x.id);
        return no_content();
    }
    let e = tries.entry(x.id.clone()).or_insert((0, now));
    if now - e.1 >= PIN_WAIT_MS {
        *e = (0, now);
    }
    e.0 += 1;
    e.1 = now;
    if e.0 >= PIN_TRIES {
        return Err(wait(PIN_WAIT_MS));
    }
    Err(ApiError::invalid("/pin", "the PIN is wrong"))
}

fn wait(ms: i64) -> ApiError {
    let mut e = ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_attempts",
        "too many wrong PINs; wait a minute and try again",
    );
    e.retry_after_s = Some(ms / 1000 + 1);
    e
}

#[cfg(test)]
mod tests;
