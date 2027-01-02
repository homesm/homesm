//! Each person's menu, and what administrators decide each menu may hold
//! (A46, docs/contracts/api.md, "Menus and presets").
//!
//! A person's own menu (`person_menu`, theirs in every home): the main menu
//! items they hide and the order they put them in, for every screen and for
//! each kind of screen they gave a menu of its own ([`KINDS`]), whether the
//! menu starts folded or open, and two choices of how the UI meets them:
//! whether the home screen's editor offers more options, and whether
//! technical details show.
//!
//! What a person's menu may hold is the administrators', kept under the same
//! home as groups are ([`crate::groups::scope`]): the main menu items left
//! out for everyone (`menu_everyone`); presets, which hide main menu items,
//! Settings sections and the home screen's tools ("Edit" and "More
//! options"), given to groups and people (`menu_preset`, `menu_given`); and
//! for one person, the items turned on and off for them (`menu_person`). An
//! item is left out of a person's menu when an administrator turned it off
//! for them, or when everyone's setting or a preset of theirs (given to
//! them, or to a group they are in, directly or through a group inside one)
//! hides it and no administrator turned it on for them: the most specific
//! wins ([`Menus::left_out`]). The person's own choice only hides more and
//! orders. Nothing here is a right: a page left out opens from its address
//! as before for whoever may use it, and the core never refuses anything
//! because a menu leaves it out. The ids are the web UI's; the core checks
//! only their shape.
//!
//! The menus change one request at a time ([`Core::menu_writes`]), each
//! from what the one before left; what names a person of a home is kept
//! only while they still are one when home.db takes it (`of_home_now`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use homesm_base::time::now_ms;
use rusqlite::{Connection, params};
use serde::{Deserialize, Deserializer};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, Principal, R, St, created, no_content, ok};
use crate::changes::FORMAT;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::groups::{Groups, scope, some_or_null};
use crate::model::Model;

/// Presets in a home at most.
pub const MAX_PRESETS: usize = 20;
/// A preset's name at most, in characters.
pub const MAX_NAME: usize = 40;
/// Items one list names at most: a person's hidden menu items and their
/// order, for every screen and for each kind; a preset's menu items or
/// Settings sections; the items left out for everyone; those turned on and
/// those turned off for one person.
pub const MAX_ITEMS: usize = 32;
/// An item's id at most, in characters.
pub const MAX_ID: usize = 32;
/// People a preset is given to at most: every person of a home.
pub const MAX_PEOPLE: usize = 100;
/// What administrators leave out of one person's menu at most, each item
/// once with its reason: those turned off for them, each preset's, and
/// everyone's (`MenuLeftOuts`' `maxItems`).
pub const MAX_LEFT_OUT: usize = MAX_ITEMS * (MAX_PRESETS + 2);
/// The main menu's item that is always shown, so that everyone finds their
/// menu.
pub const ALWAYS_MENU: &str = "settings";
/// The Settings section that is always shown: the person's own menu.
pub const ALWAYS_SECTION: &str = "menu";
/// The home screen's tools a preset may hide: "Edit", and "More options"
/// in its editor's bar.
pub const HOME_SCREEN: [&str; 2] = ["edit", "more_options"];
/// The kinds of screen a person may give a menu of its own, by the
/// browser's width: a computer from 1,024 px, a tablet narrower, a phone
/// narrower than 600 px.
pub const KINDS: [&str; 3] = ["desktop", "tablet", "phone"];

/// A menu's items: those it hides and the order of all.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screen {
    /// Main menu items it hides; never [`ALWAYS_MENU`].
    pub hidden: Vec<String>,
    /// Main menu items in the order chosen; empty, the standard order.
    pub order: Vec<String>,
}

/// A person's own menu.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Own {
    /// Main menu items they hide on every screen without a menu of its own.
    pub hidden: Vec<String>,
    /// Main menu items in the order they chose for every screen without a
    /// menu of its own.
    pub order: Vec<String>,
    /// Whether the menu starts folded to the side, as icons.
    pub folded: bool,
    /// Whether the home screen's editor offers more options.
    pub more_options: bool,
    /// Whether technical details show.
    pub technical: bool,
    /// The kinds of screen ([`KINDS`]) given a menu of their own.
    pub screens: BTreeMap<String, Screen>,
}

/// A preset: what it hides, and to whom it is given.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub id: String,
    /// The home whose groups it is given with: the first home's in a
    /// household.
    pub home: String,
    pub name: String,
    /// Main menu items it hides.
    pub menu: Vec<String>,
    /// Settings sections it hides.
    pub settings: Vec<String>,
    /// The home screen's tools it hides ([`HOME_SCREEN`]).
    pub home_screen: Vec<String>,
    pub groups: BTreeSet<String>,
    pub people: BTreeSet<String>,
    pub made: i64,
}

/// What administrators turn on and off in one person's menu in a home.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForPerson {
    /// Main menu items in their menu whatever everyone's setting and their
    /// presets hide.
    pub shown: Vec<String>,
    /// Main menu items left out of their menu.
    pub hidden: Vec<String>,
}

impl ForPerson {
    fn is_empty(&self) -> bool {
        self.shown.is_empty() && self.hidden.is_empty()
    }
}

/// Why administrators leave an item out of a person's menu.
#[derive(Debug, Clone, PartialEq)]
pub enum By {
    /// An administrator turned it off for them.
    Person,
    /// The first preset of theirs that hides it, in the order they were made.
    Preset(String),
    /// The home's menus leave it out for everyone.
    Everyone,
}

/// A main menu item left out of a person's menu, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct LeftOut {
    pub id: String,
    pub by: By,
}

/// Every preset, every person's own menu, and what each home's
/// administrators leave out for everyone and for one person.
#[derive(Debug, Clone, Default)]
pub struct Menus {
    pub presets: BTreeMap<String, Preset>,
    pub own: BTreeMap<String, Own>,
    /// The items left out for everyone, by home (as [`scope`] names it);
    /// none for a home without any.
    pub everyone: BTreeMap<String, Vec<String>>,
    /// What administrators turn on and off for one person, by home (as
    /// [`scope`] names it) and person; none for a person without any.
    pub for_person: BTreeMap<(String, String), ForPerson>,
}

impl Menus {
    /// A home's presets, in the order they were made.
    pub fn in_scope(&self, scope: &str) -> Vec<&Preset> {
        let mut list: Vec<&Preset> = self.presets.values().filter(|x| x.home == scope).collect();
        list.sort_by_key(|x| (x.made, x.id.clone()));
        list
    }

    /// The presets that hold for a person among a home's: given to them, or
    /// to a group they are in, directly or through a group inside one.
    pub fn of(&self, groups: &Groups, scope: &str, person: &str) -> Vec<&Preset> {
        let theirs: BTreeSet<&str> = groups
            .all_of(scope, person)
            .into_iter()
            .map(|g| g.id.as_str())
            .collect();
        self.in_scope(scope)
            .into_iter()
            .filter(|x| x.people.contains(person) || x.groups.iter().any(|g| theirs.contains(g.as_str())))
            .collect()
    }

    /// What administrators turn on and off for a person in a home; nothing
    /// when they turned nothing.
    pub fn set_for(&self, scope: &str, person: &str) -> ForPerson {
        self.for_person
            .get(&(scope.to_owned(), person.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    /// What administrators leave out of a person's menu in a home, each item
    /// once with the first reason that holds: turned off for them, then
    /// hidden by a preset of theirs (the first in the order they were made),
    /// then left out for everyone; an item turned on for them is shown
    /// whatever a preset or everyone's setting says. The entries come in that
    /// order, each list's in its own. Never [`ALWAYS_MENU`]; at most
    /// [`MAX_LEFT_OUT`].
    pub fn left_out(&self, groups: &Groups, scope: &str, person: &str) -> Vec<LeftOut> {
        fn add(out: &mut Vec<LeftOut>, id: &str, by: By) {
            if id != ALWAYS_MENU && !out.iter().any(|x| x.id == id) {
                out.push(LeftOut {
                    id: id.to_owned(),
                    by,
                });
            }
        }
        let set = self.set_for(scope, person);
        let mut out: Vec<LeftOut> = Vec::new();
        for id in &set.hidden {
            add(&mut out, id, By::Person);
        }
        for x in self.of(groups, scope, person) {
            for id in x.menu.iter().filter(|id| !set.shown.contains(id)) {
                add(&mut out, id, By::Preset(x.id.clone()));
            }
        }
        for id in self
            .everyone
            .get(scope)
            .into_iter()
            .flatten()
            .filter(|id| !set.shown.contains(id))
        {
            add(&mut out, id, By::Everyone);
        }
        out
    }

    /// A person is gone from the installation.
    pub fn person_gone(&mut self, person: &str) {
        self.own.remove(person);
        for x in self.presets.values_mut() {
            x.people.remove(person);
        }
        self.for_person.retain(|(_, p), _| p != person);
    }

    /// A person's membership in a home of a building ended: the home's
    /// presets are no longer given to them, and what its administrators
    /// turned on and off for them goes.
    pub fn left_home(&mut self, home: &str, person: &str) {
        for x in self.presets.values_mut().filter(|x| x.home == home) {
            x.people.remove(person);
        }
        self.for_person.remove(&(home.to_owned(), person.to_owned()));
    }

    /// A group was removed.
    pub fn group_gone(&mut self, group: &str) {
        for x in self.presets.values_mut() {
            x.groups.remove(group);
        }
    }

    /// Every group went, when the installation's use changed (their rows
    /// take what names them in `menu_given` with them).
    pub fn groups_gone(&mut self) {
        for x in self.presets.values_mut() {
            x.groups.clear();
        }
    }

    /// A home was removed, with its presets and what its administrators
    /// left out (their rows go with the home's place).
    pub fn home_removed(&mut self, home: &str) {
        self.presets.retain(|_, x| x.home != home);
        self.everyone.remove(home);
        self.for_person.retain(|(h, _), _| h != home);
    }

    /// An id for a new preset from its name, free among every home's.
    fn fresh_id(&self, name: &str) -> String {
        let slug = homesm_base::ids::slug(name, 30);
        if slug.is_empty() {
            return homesm_base::ids::new("mp_");
        }
        let base = format!("mp_{slug}");
        if !self.presets.contains_key(&base) {
            return base;
        }
        (2..1000)
            .map(|n| format!("{base}_{n}"))
            .find(|id| !self.presets.contains_key(id))
            .unwrap_or_else(|| homesm_base::ids::new("mp_"))
    }
}

// ------------------------------------------------------------------ storage

fn ids_of(v: &Json, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

fn parse(doc: &str) -> Json {
    serde_json::from_str(doc).unwrap_or(Json::Null)
}

/// Reads every preset, who has it, every person's own menu, and what each
/// home's administrators leave out for everyone and for one person.
pub fn load(conn: &Connection) -> Result<Menus, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut out = Menus::default();
    let mut st = conn
        .prepare("SELECT id, home, doc, made FROM menu_preset")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(e)?;
    for (id, home, doc, made) in rows.flatten() {
        let v = parse(&doc);
        out.presets.insert(
            id.clone(),
            Preset {
                id,
                home,
                name: v["name"].as_str().unwrap_or_default().to_owned(),
                menu: ids_of(&v, "menu"),
                settings: ids_of(&v, "settings"),
                home_screen: ids_of(&v, "home_screen"),
                groups: BTreeSet::new(),
                people: BTreeSet::new(),
                made,
            },
        );
    }
    let mut st = conn
        .prepare("SELECT preset, person, grp FROM menu_given")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(e)?;
    for (preset, person, grp) in rows.flatten() {
        let Some(x) = out.presets.get_mut(&preset) else {
            continue;
        };
        if let Some(p) = person {
            x.people.insert(p);
        }
        if let Some(g) = grp {
            x.groups.insert(g);
        }
    }
    let mut st = conn.prepare("SELECT person, doc FROM person_menu").map_err(e)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(e)?;
    for (person, doc) in rows.flatten() {
        let v = parse(&doc);
        let screens = KINDS
            .iter()
            .filter_map(|k| {
                let s = v.get("screens")?.get(*k)?;
                Some((
                    (*k).to_owned(),
                    Screen {
                        hidden: ids_of(s, "hidden"),
                        order: ids_of(s, "order"),
                    },
                ))
            })
            .collect();
        out.own.insert(
            person,
            Own {
                hidden: ids_of(&v, "hidden"),
                order: ids_of(&v, "order"),
                folded: v["folded"].as_bool().unwrap_or(false),
                more_options: v["more_options"].as_bool().unwrap_or(false),
                technical: v["technical"].as_bool().unwrap_or(false),
                screens,
            },
        );
    }
    let mut st = conn.prepare("SELECT home, doc FROM menu_everyone").map_err(e)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(e)?;
    for (home, doc) in rows.flatten() {
        let hidden = ids_of(&parse(&doc), "hidden");
        if !hidden.is_empty() {
            out.everyone.insert(home, hidden);
        }
    }
    let mut st = conn
        .prepare("SELECT home, person, doc FROM menu_person")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(e)?;
    for (home, person, doc) in rows.flatten() {
        let v = parse(&doc);
        let x = ForPerson {
            shown: ids_of(&v, "shown"),
            hidden: ids_of(&v, "hidden"),
        };
        if !x.is_empty() {
            out.for_person.insert((home, person), x);
        }
    }
    Ok(out)
}

/// The kinds of screen given a menu of their own, as `Menu.screens` and the
/// stored document have them.
fn screens_json(s: &BTreeMap<String, Screen>) -> Json {
    Json::Object(
        s.iter()
            .map(|(k, x)| (k.clone(), json!({ "hidden": x.hidden, "order": x.order })))
            .collect(),
    )
}

/// A person's own menu as its document of format 1.
fn own_doc(x: &Own) -> Json {
    json!({
        "format": FORMAT, "hidden": x.hidden, "order": x.order, "folded": x.folded,
        "more_options": x.more_options, "technical": x.technical, "screens": screens_json(&x.screens),
    })
}

/// A preset as its document of format 1, without who has it.
fn doc(x: &Preset) -> Json {
    json!({ "format": FORMAT, "name": x.name, "menu": x.menu, "settings": x.settings, "home_screen": x.home_screen })
}

/// What a home's menus leave out for everyone as its document of format 1,
/// and as one version for the record of changes (`menu_everyone`).
fn everyone_doc(hidden: &[String]) -> Json {
    json!({ "format": FORMAT, "hidden": hidden })
}

/// What administrators turn on and off for one person as its document of
/// format 1, and as one version for the record of changes (`menu_person`).
fn person_doc(x: &ForPerson) -> Json {
    json!({ "format": FORMAT, "shown": x.shown, "hidden": x.hidden })
}

fn write(conn: &Connection, x: &Preset) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    conn.execute(
        "INSERT INTO menu_preset (id, home, doc, made) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET doc = ?3",
        params![x.id, x.home, doc(x).to_string(), x.made],
    )
    .map_err(e)?;
    conn.execute("DELETE FROM menu_given WHERE preset = ?1", params![x.id])
        .map_err(e)?;
    for p in &x.people {
        conn.execute(
            "INSERT INTO menu_given (preset, person, grp) VALUES (?1, ?2, NULL)",
            params![x.id, p],
        )
        .map_err(e)?;
    }
    for g in &x.groups {
        conn.execute(
            "INSERT INTO menu_given (preset, person, grp) VALUES (?1, NULL, ?2)",
            params![x.id, g],
        )
        .map_err(e)?;
    }
    Ok(())
}

/// Writes what a home's menus leave out for everyone; none, no row.
fn write_everyone(conn: &Connection, home: &str, hidden: &[String]) -> Result<(), String> {
    let r = if hidden.is_empty() {
        conn.execute("DELETE FROM menu_everyone WHERE home = ?1", params![home])
    } else {
        conn.execute(
            "INSERT INTO menu_everyone (home, doc) VALUES (?1, ?2) ON CONFLICT(home) DO UPDATE SET doc = ?2",
            params![home, everyone_doc(hidden).to_string()],
        )
    };
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Writes what administrators turn on and off for one person in a home;
/// nothing, no row.
fn write_person(conn: &Connection, home: &str, person: &str, x: &ForPerson) -> Result<(), String> {
    let r = if x.is_empty() {
        conn.execute(
            "DELETE FROM menu_person WHERE home = ?1 AND person = ?2",
            params![home, person],
        )
    } else {
        conn.execute(
            "INSERT INTO menu_person (home, person, doc) VALUES (?1, ?2, ?3)
             ON CONFLICT(home, person) DO UPDATE SET doc = ?3",
            params![home, person, person_doc(x).to_string()],
        )
    };
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// What a person's membership in a home of a building held of the menus,
/// gone with it: the home's presets given to them, and what its
/// administrators turned on and off for them. Run in the transaction that
/// ends the membership.
pub fn forget_member(conn: &Connection, home: &str, person: &str) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    conn.execute(
        "DELETE FROM menu_given WHERE person = ?2 AND preset IN (SELECT id FROM menu_preset WHERE home = ?1)",
        params![home, person],
    )
    .map_err(e)?;
    conn.execute(
        "DELETE FROM menu_person WHERE home = ?1 AND person = ?2",
        params![home, person],
    )
    .map_err(e)?;
    Ok(())
}

/// Whether `person` is one of `home`'s people as home.db has it now, as
/// [`crate::api::of_home`] reads the model: a person of the installation,
/// and in a `building` a member of the home or the `asker`. A write that
/// names a person asks again on the database's thread, as their membership
/// may have ended (and [`forget_member`] run) since the model was read.
fn of_home_now(
    conn: &Connection,
    building: bool,
    home: &str,
    asker: &str,
    person: &str,
) -> Result<bool, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let is: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM person WHERE id = ?1)",
            [person],
            |r| r.get(0),
        )
        .map_err(e)?;
    if !is || !building || person == asker {
        return Ok(is);
    }
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM membership WHERE home = ?1 AND person = ?2)",
        params![home, person],
        |r| r.get(0),
    )
    .map_err(e)
}

/// Those of `people` still of `home` as home.db has it ([`of_home_now`]):
/// a preset is not given to one whose membership ended meanwhile.
fn still_of_home(
    conn: &Connection,
    building: bool,
    home: &str,
    asker: &str,
    people: &BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for x in people {
        if of_home_now(conn, building, home, asker, x)? {
            out.insert(x.clone());
        }
    }
    Ok(out)
}

/// A preset as one version for the record of changes: what it hides and to
/// whom it is given.
pub fn snap(conn: &Connection, id: &str) -> Option<Json> {
    let doc: String = conn
        .query_row("SELECT doc FROM menu_preset WHERE id = ?1", [id], |r| r.get(0))
        .ok()?;
    let mut v: Json = serde_json::from_str(&doc).ok()?;
    let given = |col: &str| -> Vec<String> {
        let sql =
            format!("SELECT {col} FROM menu_given WHERE preset = ?1 AND {col} IS NOT NULL ORDER BY {col}");
        conn.prepare(&sql)
            .and_then(|mut st| {
                st.query_map([id], |r| r.get::<_, String>(0))
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default()
    };
    v["groups"] = json!(given("grp"));
    v["people"] = json!(given("person"));
    Some(v)
}

/// What a home's menus leave out for everyone as one version, by the home's
/// id: none before the first change.
pub fn snap_everyone(conn: &Connection, home: &str) -> Option<Json> {
    let doc: Option<String> = conn
        .query_row("SELECT doc FROM menu_everyone WHERE home = ?1", [home], |r| {
            r.get(0)
        })
        .ok();
    let hidden = doc.map(|d| ids_of(&parse(&d), "hidden")).unwrap_or_default();
    Some(everyone_doc(&hidden))
}

/// What administrators turn on and off in one person's menu as one version,
/// by `<home>/<person>`: both empty before the first change.
pub fn snap_person(conn: &Connection, subject: &str) -> Option<Json> {
    let (home, person) = subject.split_once('/')?;
    let doc: Option<String> = conn
        .query_row(
            "SELECT doc FROM menu_person WHERE home = ?1 AND person = ?2",
            params![home, person],
            |r| r.get(0),
        )
        .ok();
    let x = doc
        .map(|d| {
            let v = parse(&d);
            ForPerson {
                shown: ids_of(&v, "shown"),
                hidden: ids_of(&v, "hidden"),
            }
        })
        .unwrap_or_default();
    Some(person_doc(&x))
}

// ------------------------------------------------------------------ checks

/// A list of item ids as the API takes them: each of the web UI's shape,
/// each once, at most [`MAX_ITEMS`], never `always` when named.
fn check_list(field: &str, list: &[String], always: Option<&str>) -> Result<Vec<String>, ApiError> {
    if list.len() > MAX_ITEMS {
        return Err(ApiError::invalid(field, format!("at most {MAX_ITEMS} items")));
    }
    let mut out: Vec<String> = Vec::new();
    for (i, id) in list.iter().enumerate() {
        let shape = !id.is_empty()
            && id.len() <= MAX_ID
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !shape {
            return Err(ApiError::invalid(
                format!("{field}/{i}"),
                format!("an item's id: a-z, 0-9 and _, at most {MAX_ID} characters"),
            ));
        }
        if always == Some(id.as_str()) {
            return Err(ApiError::invalid(
                format!("{field}/{i}"),
                format!("{id} is always shown, so that everyone finds their menu"),
            ));
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

/// A list of items that hides: [`check_list`], never `always`.
fn check_items(field: &str, list: &[String], always: &str) -> Result<Vec<String>, ApiError> {
    check_list(field, list, Some(always))
}

/// An order of main menu items: [`check_list`], `settings` anywhere.
fn check_order(field: &str, list: &[String]) -> Result<Vec<String>, ApiError> {
    check_list(field, list, None)
}

/// The home screen's tools a preset hides: each of [`HOME_SCREEN`], once.
fn check_home_screen(list: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = Vec::new();
    for (i, id) in list.iter().enumerate() {
        if !HOME_SCREEN.contains(&id.as_str()) {
            return Err(ApiError::invalid(
                format!("/home_screen/{i}"),
                format!("one of {}", HOME_SCREEN.join(", ")),
            ));
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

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

/// Who a preset is given to: groups and people of the request's home.
fn check_given(
    m: &Model,
    p: &Principal,
    groups: &[String],
    people: &[String],
) -> Result<(BTreeSet<String>, BTreeSet<String>), ApiError> {
    for g in groups {
        crate::groups::check_group(m, &p.home, g)?;
    }
    if people.len() > MAX_PEOPLE {
        return Err(ApiError::invalid(
            "/people",
            format!("at most {MAX_PEOPLE} people"),
        ));
    }
    for (i, x) in people.iter().enumerate() {
        if !m.people.contains_key(x) || !crate::api::of_home(m, p, x) {
            return Err(ApiError::invalid(
                format!("/people/{i}"),
                format!("{x} is not a person of this home"),
            ));
        }
    }
    Ok((groups.iter().cloned().collect(), people.iter().cloned().collect()))
}

/// A person of the request's home, as the per-person settings take them.
fn check_person(m: &Model, p: &Principal, person: &str) -> Result<(), ApiError> {
    if m.people.contains_key(person) && crate::api::of_home(m, p, person) {
        Ok(())
    } else {
        Err(ApiError::not_found("person"))
    }
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/menu", get(mine).put(set_mine))
        .route("/menu/everyone", get(everyone).put(set_everyone))
        .route("/menu/people/{person}", get(for_person).put(set_for_person))
        .route("/menu/presets", get(list).post(add))
        .route("/menu/presets/{id}", get(one).patch(change).delete(remove))
}

/// What administrators leave out of a menu, as the API's `MenuLeftOuts`.
fn left_out_json(list: &[LeftOut]) -> Json {
    json!(
        list.iter()
            .map(|x| match &x.by {
                By::Person => json!({ "id": x.id, "by": "person" }),
                By::Preset(id) => json!({ "id": x.id, "by": "preset", "preset": id }),
                By::Everyone => json!({ "id": x.id, "by": "everyone" }),
            })
            .collect::<Vec<_>>()
    )
}

/// The asker's menu: their own choice, the presets that hold for them, and
/// what administrators leave out of the main menu (with why), of Settings
/// and of the home screen.
pub fn menu_json(m: &Model, p: &Principal) -> Json {
    let s = scope(m, &p.home);
    let own = m.menus.own.get(&p.person).cloned().unwrap_or_default();
    let presets = m.menus.of(&m.groups, &s, &p.person);
    let left = m.menus.left_out(&m.groups, &s, &p.person);
    let mut settings: Vec<String> = Vec::new();
    let mut home_screen: Vec<String> = Vec::new();
    for x in &presets {
        for id in &x.home_screen {
            if !home_screen.contains(id) {
                home_screen.push(id.clone());
            }
        }
        for id in &x.settings {
            if !settings.contains(id) {
                settings.push(id.clone());
            }
        }
    }
    json!({
        "hidden": own.hidden,
        "order": own.order,
        "folded": own.folded,
        "more_options": own.more_options,
        "technical": own.technical,
        "screens": screens_json(&own.screens),
        "presets": presets.iter().map(|x| json!({ "id": x.id, "name": x.name, "menu": x.menu, "settings": x.settings, "home_screen": x.home_screen })).collect::<Vec<_>>(),
        "left_out": left_out_json(&left),
        "not_shown": {
            "menu": left.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            "settings": settings,
            "home_screen": home_screen,
        },
    })
}

/// Tells every open page of `scope`'s people (of one person, when named)
/// that their menu may have changed.
pub fn changed(core: &Arc<Core>, scope: &str, person: Option<&str>) {
    core.bus.send(
        Topic::Menu {
            home: Some(scope.to_owned()),
            person: person.map(str::to_owned),
        },
        Json::Null,
    );
}

/// Tells every open page of a person, in every home they belong to, that
/// their own choice changed: it is theirs in every home.
pub fn changed_everywhere(core: &Arc<Core>, person: &str) {
    core.bus.send(
        Topic::Menu {
            home: None,
            person: Some(person.to_owned()),
        },
        Json::Null,
    );
}

async fn mine(State(core): St, Auth(p): Auth) -> R {
    ok(menu_json(&lock(&core.model), &p))
}

/// A field that may be left out but is never `null`: a value as `Some(_)`,
/// left out as `None` (with `#[serde(default)]`), and `null` refused as the
/// field's type refuses it, so that the request is `invalid`.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A person's own choice (`MenuChoice`): every field left out stays as it
/// is; none is `null` but a kind of screen's ([`ScreensIn`]).
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct OwnIn {
    #[serde(default, deserialize_with = "given")]
    hidden: Option<Vec<String>>,
    #[serde(default, deserialize_with = "given")]
    order: Option<Vec<String>>,
    #[serde(default, deserialize_with = "given")]
    folded: Option<bool>,
    #[serde(default, deserialize_with = "given")]
    more_options: Option<bool>,
    #[serde(default, deserialize_with = "given")]
    technical: Option<bool>,
    #[serde(default, deserialize_with = "given")]
    screens: Option<ScreensIn>,
}

/// The kinds of screen's menus: a kind left out stays as it is, one set to
/// `null` shows the menu of every screen again.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ScreensIn {
    #[serde(default, deserialize_with = "some_or_null")]
    desktop: Option<Option<ScreenIn>>,
    #[serde(default, deserialize_with = "some_or_null")]
    tablet: Option<Option<ScreenIn>>,
    #[serde(default, deserialize_with = "some_or_null")]
    phone: Option<Option<ScreenIn>>,
}

/// A kind of screen's own menu (`MenuScreenChoice`), neither list `null`.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ScreenIn {
    #[serde(default, deserialize_with = "given")]
    hidden: Option<Vec<String>>,
    #[serde(default, deserialize_with = "given")]
    order: Option<Vec<String>>,
}

/// A person's own menu after their choice `b`: each field given replaces
/// what `was` had. A kind of screen given keeps what its own menu had for
/// each field left out, or, without one, takes it from the menu of every
/// screen as `b` leaves it; a kind set to `null` has none again.
fn chosen(was: Own, b: OwnIn) -> Result<Own, ApiError> {
    let mut x = was;
    if let Some(l) = &b.hidden {
        x.hidden = check_items("/hidden", l, ALWAYS_MENU)?;
    }
    if let Some(l) = &b.order {
        x.order = check_order("/order", l)?;
    }
    if let Some(v) = b.folded {
        x.folded = v;
    }
    if let Some(v) = b.more_options {
        x.more_options = v;
    }
    if let Some(v) = b.technical {
        x.technical = v;
    }
    let s = b.screens.unwrap_or_default();
    for (kind, choice) in [("desktop", s.desktop), ("tablet", s.tablet), ("phone", s.phone)] {
        match choice {
            None => {}
            Some(None) => {
                x.screens.remove(kind);
            }
            Some(Some(c)) => {
                let mut own = x.screens.get(kind).cloned().unwrap_or_else(|| Screen {
                    hidden: x.hidden.clone(),
                    order: x.order.clone(),
                });
                if let Some(l) = &c.hidden {
                    own.hidden = check_items(&format!("/screens/{kind}/hidden"), l, ALWAYS_MENU)?;
                }
                if let Some(l) = &c.order {
                    own.order = check_order(&format!("/screens/{kind}/order"), l)?;
                }
                x.screens.insert(kind.to_owned(), own);
            }
        }
    }
    Ok(x)
}

async fn set_mine(State(core): St, Auth(p): Auth, Body(b): Body<OwnIn>) -> R {
    // One change at a time: a choice is merged onto what the one before it
    // left, in home.db and in memory alike.
    let _one = core.menu_writes.lock().await;
    let own = {
        let m = lock(&core.model);
        if !m.people.contains_key(&p.person) {
            return Err(ApiError::not_found("person"));
        }
        chosen(m.menus.own.get(&p.person).cloned().unwrap_or_default(), b)?
    };
    let (person, d) = (p.person.clone(), own_doc(&own).to_string());
    // Kept only while the person is: one removed meanwhile keeps no menu.
    let kept = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person_menu (person, doc) SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM person WHERE id = ?1)
                     ON CONFLICT(person) DO UPDATE SET doc = ?2",
                    params![person, d],
                )
                .map(|n| n > 0)
                .map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        if !kept || !m.people.contains_key(&p.person) {
            return Err(ApiError::not_found("person"));
        }
        m.menus.own.insert(p.person.clone(), own);
    }
    changed_everywhere(&core, &p.person);
    ok(menu_json(&lock(&core.model), &p))
}

/// What a home's menus leave out for everyone, as the API's `MenuEveryone`.
fn everyone_json(m: &Model, scope: &str) -> Json {
    json!({ "hidden": m.menus.everyone.get(scope).cloned().unwrap_or_default() })
}

async fn everyone(State(core): St, Auth(p): Auth) -> R {
    p.need_admin()?;
    let m = lock(&core.model);
    ok(everyone_json(&m, &scope(&m, &p.home)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EveryoneIn {
    hidden: Vec<String>,
}

async fn set_everyone(State(core): St, Auth(p): Auth, Body(b): Body<EveryoneIn>) -> R {
    p.need_admin()?;
    let hidden = check_items("/hidden", &b.hidden, ALWAYS_MENU)?;
    let _one = core.menu_writes.lock().await;
    let s = scope(&lock(&core.model), &p.home);
    let (home, by, list) = (s.clone(), p.person.clone(), hidden.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap_everyone(&tx, &home);
            write_everyone(&tx, &home, &list)?;
            crate::changes::record(&tx, Some(&by), "menu_everyone.changed", &home, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        if hidden.is_empty() {
            m.menus.everyone.remove(&s);
        } else {
            m.menus.everyone.insert(s.clone(), hidden);
        }
    }
    changed(&core, &s, None);
    ok(everyone_json(&lock(&core.model), &s))
}

/// What administrators turn on and off for a person in a home, as the API's
/// `MenuForPerson`, with what their menu then leaves out.
fn person_json(m: &Model, scope: &str, person: &str) -> Json {
    let x = m.menus.set_for(scope, person);
    json!({
        "person": person, "shown": x.shown, "hidden": x.hidden,
        "left_out": left_out_json(&m.menus.left_out(&m.groups, scope, person)),
    })
}

async fn for_person(State(core): St, Auth(p): Auth, Path(person): Path<String>) -> R {
    p.need_admin()?;
    let m = lock(&core.model);
    check_person(&m, &p, &person)?;
    ok(person_json(&m, &scope(&m, &p.home), &person))
}

/// `MenuForPersonChange`: both lists, replacing what they were.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForPersonIn {
    shown: Vec<String>,
    hidden: Vec<String>,
}

/// Both lists as [`check_items`] takes them, an id in one of them only.
fn check_for_person(b: &ForPersonIn) -> Result<ForPerson, ApiError> {
    let shown = check_items("/shown", &b.shown, ALWAYS_MENU)?;
    let hidden = check_items("/hidden", &b.hidden, ALWAYS_MENU)?;
    if let Some(i) = b.hidden.iter().position(|id| shown.contains(id)) {
        return Err(ApiError::invalid(
            format!("/hidden/{i}"),
            format!(
                "{} is in /shown too: an item is turned on or off, in one list only",
                b.hidden[i]
            ),
        ));
    }
    Ok(ForPerson { shown, hidden })
}

async fn set_for_person(
    State(core): St,
    Auth(p): Auth,
    Path(person): Path<String>,
    Body(b): Body<ForPersonIn>,
) -> R {
    p.need_admin()?;
    let _one = core.menu_writes.lock().await;
    let (s, building) = {
        let m = lock(&core.model);
        check_person(&m, &p, &person)?;
        (scope(&m, &p.home), m.building.on)
    };
    let x = check_for_person(&b)?;
    let (home, who, by, row) = (s.clone(), person.clone(), p.person.clone(), x.clone());
    // The person's membership may end while this waits for home.db: what is
    // set for them is written only while they are still of the home, so
    // that it never outlives the membership (`forget_member`).
    let written = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            if !of_home_now(&tx, building, &home, &by, &who)? {
                return Ok(false);
            }
            let subject = format!("{home}/{who}");
            let before = snap_person(&tx, &subject);
            write_person(&tx, &home, &who, &row)?;
            crate::changes::record(&tx, Some(&by), "menu_person.changed", &subject, before)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(true)
        })
        .await?;
    {
        let mut m = lock(&core.model);
        let key = (s.clone(), person.clone());
        // Ended since it was written: home.db no longer holds it either.
        let gone = check_person(&m, &p, &person).is_err();
        if !written || gone {
            m.menus.for_person.remove(&key);
            return Err(ApiError::not_found("person"));
        }
        if x.is_empty() {
            m.menus.for_person.remove(&key);
        } else {
            m.menus.for_person.insert(key, x);
        }
    }
    changed(&core, &s, Some(&person));
    ok(person_json(&lock(&core.model), &s, &person))
}

/// A preset as the API's `MenuPreset`.
fn preset_json(x: &Preset) -> Json {
    json!({
        "id": x.id, "name": x.name, "menu": x.menu, "settings": x.settings,
        "home_screen": x.home_screen, "groups": x.groups, "people": x.people,
    })
}

/// A preset of the request's home.
fn find<'a>(m: &'a Model, p: &Principal, id: &str) -> Result<&'a Preset, ApiError> {
    let s = scope(m, &p.home);
    m.menus
        .presets
        .get(id)
        .filter(|x| x.home == s)
        .ok_or_else(|| ApiError::not_found("menu preset"))
}

async fn list(State(core): St, Auth(p): Auth) -> R {
    p.need_admin()?;
    let m = lock(&core.model);
    let s = scope(&m, &p.home);
    ok(json!(
        m.menus
            .in_scope(&s)
            .into_iter()
            .map(preset_json)
            .collect::<Vec<_>>()
    ))
}

async fn one(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    let m = lock(&core.model);
    ok(preset_json(find(&m, &p, &id)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetNew {
    name: String,
    #[serde(default)]
    menu: Vec<String>,
    #[serde(default)]
    settings: Vec<String>,
    #[serde(default)]
    home_screen: Vec<String>,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    people: Vec<String>,
}

/// A preset as home.db and memory keep it after a write that gave it to
/// `people` (as [`still_of_home`] left them): without anyone whose
/// membership ended since, whose rows [`forget_member`] took.
fn keep_given(core: &Core, p: &Principal, mut x: Preset, people: BTreeSet<String>) -> Preset {
    let mut m = lock(&core.model);
    x.people = people;
    x.people
        .retain(|q| m.people.contains_key(q) && crate::api::of_home(&m, p, q));
    m.menus.presets.insert(x.id.clone(), x.clone());
    x
}

async fn add(State(core): St, Auth(p): Auth, Body(b): Body<PresetNew>) -> R {
    p.need_admin()?;
    // One at a time: the limit and a fresh id are read from what the last
    // write left.
    let _one = core.menu_writes.lock().await;
    let (x, building) = {
        let m = lock(&core.model);
        let s = scope(&m, &p.home);
        if m.menus.in_scope(&s).len() >= MAX_PRESETS {
            return Err(ApiError::limit_reached(
                Limit::MenuPresets,
                format!("a home has at most {MAX_PRESETS} menu presets"),
            ));
        }
        let (groups, people) = check_given(&m, &p, &b.groups, &b.people)?;
        let name = check_name(&b.name)?;
        let x = Preset {
            id: m.menus.fresh_id(&name),
            home: s,
            name,
            menu: check_items("/menu", &b.menu, ALWAYS_MENU)?,
            settings: check_items("/settings", &b.settings, ALWAYS_SECTION)?,
            home_screen: check_home_screen(&b.home_screen)?,
            groups,
            people,
            made: now_ms(),
        };
        (x, m.building.on)
    };
    let (mut row, by) = (x.clone(), p.person.clone());
    let people = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            row.people = still_of_home(&tx, building, &row.home, &by, &row.people)?;
            write(&tx, &row)?;
            crate::changes::record(&tx, Some(&by), "menu_preset.added", &row.id, None)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(row.people)
        })
        .await?;
    let x = keep_given(&core, &p, x, people);
    changed(&core, &x.home, None);
    created(preset_json(&x))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetChange {
    name: Option<String>,
    menu: Option<Vec<String>>,
    settings: Option<Vec<String>>,
    /// `null`, as a version from before it was kept puts back: none.
    #[serde(default, deserialize_with = "some_or_null")]
    home_screen: Option<Option<Vec<String>>>,
    groups: Option<Vec<String>>,
    people: Option<Vec<String>>,
}

async fn change(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<PresetChange>) -> R {
    p.need_admin()?;
    let _one = core.menu_writes.lock().await;
    let (next, building) = {
        let m = lock(&core.model);
        let mut next = find(&m, &p, &id)?.clone();
        if let Some(n) = &b.name {
            next.name = check_name(n)?;
        }
        if let Some(l) = &b.menu {
            next.menu = check_items("/menu", l, ALWAYS_MENU)?;
        }
        if let Some(l) = &b.settings {
            next.settings = check_items("/settings", l, ALWAYS_SECTION)?;
        }
        if let Some(l) = &b.home_screen {
            next.home_screen = check_home_screen(l.as_deref().unwrap_or_default())?;
        }
        let groups: Vec<String> = b
            .groups
            .clone()
            .unwrap_or_else(|| next.groups.iter().cloned().collect());
        let people: Vec<String> = b
            .people
            .clone()
            .unwrap_or_else(|| next.people.iter().cloned().collect());
        (next.groups, next.people) = check_given(&m, &p, &groups, &people)?;
        (next, m.building.on)
    };
    let (mut row, by) = (next.clone(), p.person.clone());
    let people = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &row.id);
            row.people = still_of_home(&tx, building, &row.home, &by, &row.people)?;
            write(&tx, &row)?;
            crate::changes::record(&tx, Some(&by), "menu_preset.changed", &row.id, before)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(row.people)
        })
        .await?;
    let next = keep_given(&core, &p, next, people);
    changed(&core, &next.home, None);
    ok(preset_json(&next))
}

async fn remove(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    let _one = core.menu_writes.lock().await;
    let x = find(&lock(&core.model), &p, &id)?.clone();
    let (gid, by) = (x.id.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = snap(&tx, &gid);
            tx.execute("DELETE FROM menu_preset WHERE id = ?1", params![gid])
                .map_err(|e| e.to_string())?;
            crate::changes::record(&tx, Some(&by), "menu_preset.removed", &gid, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).menus.presets.remove(&x.id);
    changed(&core, &x.home, None);
    no_content()
}

#[cfg(test)]
mod tests;
