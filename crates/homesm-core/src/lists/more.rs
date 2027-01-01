//! More options for lists (architecture.md A55 and A52;
//! docs/contracts/api.md, "Lists kept in HomeSM", "More options"): what a
//! person who turns on "More options" sets up, which everyone then sees and
//! which an edit without it keeps.
//!
//! An item's: steps (one level, at most [`MAX_STEPS`]), tags, "show N days
//! before it is due", stars for a chore, a rotation of whose turn it is
//! ("Amy this week, Bo next"), a price and a photo. All but the steps and
//! the photo are in its document (`list_item.more`'s `extra`, boxed: an
//! item without them costs one pointer). The steps are on disk in its row
//! (`list_item.more`'s `steps`), read when asked for; memory holds how many
//! there are and how many are done. The photo is a file of the data folder
//! (`list-photos/<item>`), never in memory or `home.db`: memory holds its
//! version; it goes once its item has left the list and its undo has
//! passed.
//!
//! A list's: store orders (several shops, each with its own order of the
//! list's sections, one chosen when a trip starts), saved views (by whom an
//! item is for, its tags and when it is due), rewards with each person's
//! stars and the claims waiting for someone who may configure the list,
//! held in memory and kept in `list.more` (`stores`, `views`, `rewards`,
//! `stars`, `claims`); and templates (`list.more`'s `templates`), on disk
//! only, read when used.
//!
//! Rotations by the calendar turn at the home's midnight, on the lists' one
//! timer, which also removes the photos of items gone.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body as RawBody;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{SECOND, civil_from_days, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::words::{language_of, words};
use super::{Added, By, Item, ItemChange, Lists, More, R, UNDO_FOR, act_of, answer, home_of, list_json, may};
use crate::api::{ApiError, Auth, Body, Principal};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// Steps of an item, one level.
pub const MAX_STEPS: usize = 20;
/// Tags on an item.
pub const MAX_TAGS: usize = 10;
/// Characters in a tag.
pub const MAX_TAG: usize = 32;
/// Days before its due date an item may be kept out of sight.
pub const MAX_SHOW_BEFORE: u16 = 366;
/// Stars one chore gives.
pub const MAX_STARS: u8 = 10;
/// People who take turns.
pub const MAX_TURNS: usize = 10;
/// The highest price, in the home's currency; prices are kept to a thousandth.
pub const MAX_PRICE: f64 = 1_000_000.0;
/// Photos in a home, each at most [`crate::pictures::MAX_BYTES`].
pub const MAX_PHOTOS: usize = 200;
/// Stores on one list.
pub const MAX_STORES: usize = 10;
/// Saved views on one list.
pub const MAX_VIEWS: usize = 10;
/// Rewards on one list.
pub const MAX_REWARDS: usize = 20;
/// Claims waiting on one list.
pub const MAX_CLAIMS: usize = 20;
/// Stars a reward costs, at most.
pub const MAX_REWARD_STARS: u32 = 999;
/// Templates on one list.
pub const MAX_TEMPLATES: usize = 10;
/// Items in one template.
pub const MAX_TEMPLATE_ITEMS: usize = 100;
/// Characters in the name of a store, a view, a reward or a template.
const MAX_NAME: usize = 40;
/// Sections a store's order names, at most: a list's sections.
const MAX_ORDER: usize = super::shop::MAX_SECTIONS;
/// The data folder's folder of the items' photos.
pub const PHOTOS: &str = "list-photos";

fn is_zero(n: &u8) -> bool {
    *n == 0
}

fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn invalid(field: impl Into<String>, why: &str) -> ApiError {
    ApiError::invalid(field, why)
}

fn limit(msg: &str) -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg)
}

// ------------------------------------------------------------------ an item's fields

/// How often a rotation passes to the next person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Every {
    /// Each time it is done.
    Done,
    Day,
    Week,
    Month,
}

impl Every {
    pub fn as_str(self) -> &'static str {
        match self {
            Every::Done => "done",
            Every::Day => "day",
            Every::Week => "week",
            Every::Month => "month",
        }
    }

    pub fn parse(s: &str) -> Option<Every> {
        [Every::Done, Every::Day, Every::Week, Every::Month]
            .into_iter()
            .find(|e| e.as_str() == s)
    }
}

/// People taking turns at an item: whose turn it is is who it is for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rotate {
    pub people: Box<[Box<str>]>,
    pub every: Every,
    /// The home's day (days since 1970) on which the first person's turn
    /// began.
    pub from: i64,
    /// Whose turn it is, when they take turns each time it is done.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub turn: u8,
}

/// How many steps an item has and how many of them are done; the steps
/// are on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Steps {
    pub all: u8,
    pub done: u8,
    /// A step ticked off before this moment is to do again: the item
    /// repeated then.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub round: i64,
}

/// An item's fields of More options, as its `more.extra` keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Extra {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Steps>,
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub tags: Box<[Box<str>]>,
    /// Days before its due date it is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_before: Option<u16>,
    /// Stars it gives whoever does it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<Rotate>,
    /// Its price in thousandths of the home's currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<u32>,
    /// When its photo was set: the photo's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<i64>,
}

/// A step as the item's row keeps it: its text and when it was ticked off.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Step {
    t: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<i64>,
}

pub fn extra_of(it: &Item) -> Option<&Extra> {
    it.more.extra.as_deref()
}

fn tidy(more: &mut More) {
    if more.extra.as_deref().is_some_and(|x| *x == Extra::default()) {
        more.extra = None;
    }
}

fn price_number(p: u32) -> f64 {
    f64::from(p) / 1000.0
}

/// An item's fields as the API answers them, added to its JSON.
pub(super) fn item_json(more: &More, v: &mut Json) {
    let Some(x) = more.extra.as_deref() else {
        return;
    };
    if let Some(s) = x.steps {
        v["steps"] = json!({ "done": s.done, "all": s.all });
    }
    if !x.tags.is_empty() {
        v["tags"] = json!(x.tags);
    }
    if let Some(d) = x.show_before {
        v["show_before"] = json!(d);
    }
    if let Some(s) = x.stars {
        v["stars"] = json!(s);
    }
    if let Some(r) = &x.rotate {
        v["rotate"] = json!({ "people": r.people, "every": r.every.as_str() });
    }
    if let Some(p) = x.price {
        v["price"] = json!(price_number(p));
    }
    if let Some(p) = x.photo {
        v["photo"] = json!(format!("{p:x}"));
    }
}

/// Whether an item is shown by now: one kept out of sight until some days
/// before it is due is not, before then. `tomorrow` is when the home's
/// next day begins.
pub fn shown(it: &Item, tomorrow: i64, tz: &TimeZone) -> bool {
    match (it.due, extra_of(it).and_then(|x| x.show_before)) {
        (Some(d), Some(n)) => {
            let day = match d {
                super::Due::Date(d) => d,
                super::Due::At(t) => tz.local_day(t),
            };
            day - i64::from(n) < tz.local_day(tomorrow)
        }
        _ => true,
    }
}

// ------------------------------------------------------------------ changes

/// The fields as a new item or a change brings them, not yet checked.
#[derive(Debug, Default, Clone, Copy)]
pub struct Raw<'a> {
    pub step_list: Option<&'a Json>,
    pub tags: Option<&'a Json>,
    pub show_before: Option<&'a Json>,
    pub stars: Option<&'a Json>,
    pub rotate: Option<&'a Json>,
    pub price: Option<&'a Json>,
}

/// People taking turns and how often, as a change sets them.
pub type Turns = (Box<[Box<str>]>, Every);

/// What a new item or a change sets of these fields, checked; each given
/// replaces the item's (`Some(None)`, an empty list: removes it).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub steps: Option<Vec<(String, bool)>>,
    pub tags: Option<Box<[Box<str>]>>,
    pub show_before: Option<Option<u16>>,
    pub stars: Option<Option<u8>>,
    pub rotate: Option<Option<Turns>>,
    pub price: Option<Option<u32>>,
}

/// Whether a person is one of a home's.
fn of_home(m: &Model, home: &str, person: &str) -> bool {
    m.people.contains_key(person) && (!m.building.on || m.building.membership(home, person).is_some())
}

fn null_or<'a, T>(
    v: Option<&'a Json>,
    f: impl FnOnce(&'a Json) -> Result<T, ApiError>,
) -> Result<Option<Option<T>>, ApiError> {
    match v {
        None => Ok(None),
        Some(Json::Null) => Ok(Some(None)),
        Some(x) => f(x).map(|t| Some(Some(t))),
    }
}

/// Tags as they are kept: each trimmed, without a `#` in front, 1 to 32
/// characters without spaces, each once (in any case).
pub fn clean_tags(field: &str, list: &[Json]) -> Result<Box<[Box<str>]>, ApiError> {
    if list.len() > MAX_TAGS {
        return Err(invalid(field, "at most 10 tags"));
    }
    let mut out: Vec<Box<str>> = Vec::new();
    for (i, t) in list.iter().enumerate() {
        let s = t
            .as_str()
            .map(|s| s.trim().trim_start_matches('#'))
            .unwrap_or_default();
        let n = s.chars().count();
        if n == 0 || n > MAX_TAG || s.chars().any(|c| c.is_whitespace() || c.is_control() || c == '#') {
            return Err(invalid(
                format!("{field}/{i}"),
                "a word of 1 to 32 characters, without spaces",
            ));
        }
        let key = s.to_lowercase();
        if !out.iter().any(|x| x.to_lowercase() == key) {
            out.push(s.into());
        }
    }
    Ok(out.into_boxed_slice())
}

fn read_steps(x: &Json) -> Result<Vec<(String, bool)>, ApiError> {
    let Some(list) = x.as_array() else {
        return Err(invalid("/step_list", "steps, or null"));
    };
    if list.len() > MAX_STEPS {
        return Err(invalid("/step_list", "at most 20 steps"));
    }
    let mut out = Vec::new();
    for (i, s) in list.iter().enumerate() {
        let at = format!("/step_list/{i}");
        let Some(o) = s
            .as_object()
            .filter(|o| o.keys().all(|k| k == "text" || k == "done"))
        else {
            return Err(invalid(at, "{text, done}"));
        };
        let text = o
            .get("text")
            .and_then(Json::as_str)
            .ok_or_else(|| invalid(format!("{at}/text"), "a text"))?;
        let text = super::clean_text(&format!("{at}/text"), text)?;
        let done = match o.get("done") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return Err(invalid(format!("{at}/done"), "true or false")),
        };
        out.push((text, done));
    }
    Ok(out)
}

/// A price: a number from 0 to a million, kept to a thousandth.
pub fn read_price(field: &str, x: &Json) -> Result<u32, ApiError> {
    let n = x
        .as_f64()
        .filter(|n| n.is_finite() && (0.0..=MAX_PRICE).contains(n))
        .ok_or_else(|| invalid(field, "a price from 0 to 1000000"))?;
    Ok((n * 1000.0).round() as u32)
}

fn small(field: &str, x: &Json, max: u64) -> Result<u64, ApiError> {
    x.as_u64()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| invalid(field, &format!("a whole number from 1 to {max}")))
}

impl Change {
    /// Whether it sets a field.
    pub fn sets(&self) -> bool {
        *self != Change::default()
    }

    /// Checks the fields for a list of a home.
    pub fn read(m: &Model, home: &str, raw: Raw) -> Result<Change, ApiError> {
        let steps = match raw.step_list {
            None => None,
            Some(Json::Null) => Some(Vec::new()),
            Some(x) => Some(read_steps(x)?),
        };
        let tags = match raw.tags {
            None => None,
            Some(Json::Null) => Some(Box::default()),
            Some(Json::Array(list)) => Some(clean_tags("/tags", list)?),
            Some(_) => return Err(invalid("/tags", "words, or null")),
        };
        let show_before = null_or(raw.show_before, |x| {
            small("/show_before", x, u64::from(MAX_SHOW_BEFORE)).map(|n| n as u16)
        })?;
        let stars = null_or(raw.stars, |x| {
            small("/stars", x, u64::from(MAX_STARS)).map(|n| n as u8)
        })?;
        let price = null_or(raw.price, |x| read_price("/price", x))?;
        let rotate = null_or(raw.rotate, |x| {
            let Some(o) = x
                .as_object()
                .filter(|o| o.keys().all(|k| k == "people" || k == "every"))
            else {
                return Err(invalid("/rotate", "{people, every} or null"));
            };
            let every = o
                .get("every")
                .and_then(Json::as_str)
                .and_then(Every::parse)
                .ok_or_else(|| invalid("/rotate/every", "done, day, week or month"))?;
            let list = o
                .get("people")
                .and_then(Json::as_array)
                .filter(|l| (2..=MAX_TURNS).contains(&l.len()))
                .ok_or_else(|| invalid("/rotate/people", "2 to 10 people of this home"))?;
            let mut people: Vec<Box<str>> = Vec::new();
            for (i, p) in list.iter().enumerate() {
                let Some(p) = p.as_str().filter(|p| of_home(m, home, p)) else {
                    return Err(invalid(format!("/rotate/people/{i}"), "a person of this home"));
                };
                if people.iter().any(|x| **x == *p) {
                    return Err(invalid(format!("/rotate/people/{i}"), "each person once"));
                }
                people.push(p.into());
            }
            Ok((people.into_boxed_slice(), every))
        })?;
        Ok(Change {
            steps,
            tags,
            show_before,
            stars,
            rotate,
            price,
        })
    }
}

fn week(day: i64) -> i64 {
    // 1970-01-01 was a Thursday: weeks begin on Mondays.
    (day + 3).div_euclid(7)
}

fn month(day: i64) -> i64 {
    let (y, m, _) = civil_from_days(day);
    y * 12 + i64::from(m)
}

/// Whose turn it is on a home's day.
pub fn turn_on(r: &Rotate, day: i64) -> Option<&str> {
    let n = r.people.len() as i64;
    if n == 0 {
        return None;
    }
    let i = match r.every {
        Every::Done => i64::from(r.turn),
        Every::Day => day - r.from,
        Every::Week => week(day) - week(r.from),
        Every::Month => month(day) - month(r.from),
    }
    .rem_euclid(n);
    r.people.get(i as usize).map(|p| &**p)
}

/// Makes the item for the person whose turn it is; answers whether that
/// changed it (its shares start again).
fn give_turn(it: &mut Item, day: i64) -> bool {
    let Some(person) = extra_of(it)
        .and_then(|x| x.rotate.as_ref())
        .and_then(|r| turn_on(r, day))
        .map(str::to_owned)
    else {
        return false;
    };
    let t = it.more.todo.get_or_insert_with(Box::default);
    if t.people.len() == 1 && t.people.first().is_some_and(|p| **p == *person) {
        return false;
    }
    t.people = vec![Box::<str>::from(person)].into_boxed_slice();
    t.shares = Box::default();
    true
}

/// Puts a change's fields on an item (its steps' texts aside, which are
/// written on their own); answers whether it changed. A rotation set
/// begins with its first person, today.
pub fn apply(it: &mut Item, c: &Change, at: i64, tz: &TimeZone) -> bool {
    let before = it.more.clone();
    let today = tz.local_day(at);
    {
        let x = it.more.extra.get_or_insert_with(Box::default);
        if let Some(s) = &c.steps {
            let round = x.steps.map_or(0, |s| s.round);
            x.steps = (!s.is_empty()).then(|| Steps {
                all: s.len() as u8,
                done: s.iter().filter(|(_, d)| *d).count() as u8,
                round,
            });
        }
        if let Some(t) = &c.tags {
            x.tags = t.clone();
        }
        if let Some(d) = c.show_before {
            x.show_before = d;
        }
        if let Some(s) = c.stars {
            x.stars = s;
        }
        if let Some(p) = c.price {
            x.price = p;
        }
        if let Some(r) = &c.rotate {
            match r {
                None => x.rotate = None,
                Some((people, every)) => {
                    let same = x
                        .rotate
                        .as_ref()
                        .is_some_and(|o| o.people == *people && o.every == *every);
                    if !same {
                        x.rotate = Some(Rotate {
                            people: people.clone(),
                            every: *every,
                            from: today,
                            turn: 0,
                        });
                    }
                }
            }
        }
    }
    tidy(&mut it.more);
    if c.rotate.is_some() {
        give_turn(it, today);
    }
    it.more != before
}

/// The steps of a change as the item's row keeps them, when it sets
/// them: none removes them. A step ticked off is so from `at` (after the
/// last time the item repeated).
pub fn steps_doc(it: &Item, c: &Change, at: i64) -> Option<Option<String>> {
    let s = c.steps.as_ref()?;
    if s.is_empty() {
        return Some(None);
    }
    let round = extra_of(it).and_then(|x| x.steps).map_or(0, |s| s.round);
    let at = at.max(round + 1);
    let v: Vec<Step> = s
        .iter()
        .map(|(t, d)| Step {
            t: t.clone(),
            at: d.then_some(at),
        })
        .collect();
    Some(serde_json::to_string(&v).ok())
}

/// Writes an item's steps, or removes them.
pub fn write_steps(conn: &Connection, item: &str, doc: Option<&str>) -> rusqlite::Result<()> {
    match doc {
        Some(d) => conn.execute(
            "UPDATE list_item SET more = json_set(coalesce(more, '{}'), '$.steps', json(?2)) WHERE id = ?1",
            params![item, d],
        ),
        None => conn.execute(
            "UPDATE list_item SET more = nullif(json_remove(more, '$.steps'), '{}') WHERE id = ?1",
            params![item],
        ),
    }
    .map(|_| ())
}

/// An item's steps as its row keeps them.
fn read_steps_doc(conn: &Connection, item: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT json_extract(more, '$.steps') FROM list_item WHERE id = ?1",
        params![item],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
}

/// The steps of items, by item, for an undo that brings them back.
pub fn steps_of(conn: &Connection, items: &[String]) -> rusqlite::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for id in items {
        if let Some(d) = read_steps_doc(conn, id)? {
            out.push((id.clone(), d));
        }
    }
    Ok(out)
}

/// Writes steps back.
pub fn write_steps_back(conn: &Connection, steps: &[(String, String)]) -> rusqlite::Result<()> {
    for (id, d) in steps {
        write_steps(conn, id, Some(d))?;
    }
    Ok(())
}

/// The ids of a list's items with steps that `goes` picks.
pub(super) fn with_steps(l: &Lists, list: &str, goes: impl Fn(&Item) -> bool) -> Vec<String> {
    l.items
        .get(list)
        .map(|v| {
            v.iter()
                .filter(|i| extra_of(i).is_some_and(|x| x.steps.is_some()) && goes(i))
                .map(|i| i.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// One item's steps, with its JSON: each step's text and whether it is done.
pub(super) async fn one_json(core: &Core, it: &Item, v: &mut Json) -> Result<(), ApiError> {
    let Some(s) = extra_of(it).and_then(|x| x.steps) else {
        return Ok(());
    };
    let id = it.id.clone();
    let doc = core
        .db
        .call(move |dbs| read_steps_doc(&dbs.home, &id).map_err(|e| e.to_string()))
        .await?;
    let steps: Vec<Step> = doc
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default();
    v["step_list"] = Json::Array(
        steps
            .into_iter()
            .map(|x| json!({ "text": x.t, "done": x.at.is_some_and(|a| a > s.round) }))
            .collect(),
    );
    Ok(())
}

/// An item was ticked off whole (`before` as it was): one that repeated
/// starts its steps again, and a rotation by turns passes to the next
/// person.
pub fn ticked(it: &mut Item, before: &Item, at: i64) {
    let whole = it.done || it.due != before.due;
    if !whole {
        return;
    }
    let repeated = !it.done;
    let Some(x) = it.more.extra.as_deref_mut() else {
        return;
    };
    if repeated && let Some(s) = x.steps.as_mut() {
        s.done = 0;
        s.round = at;
    }
    let next = match x.rotate.as_mut() {
        Some(r) if r.every == Every::Done && !r.people.is_empty() => {
            r.turn = ((usize::from(r.turn) + 1) % r.people.len()) as u8;
            r.people.get(usize::from(r.turn)).cloned()
        }
        _ => None,
    };
    if let Some(p) = next {
        let t = it.more.todo.get_or_insert_with(Box::default);
        t.people = vec![p].into_boxed_slice();
        t.shares = Box::default();
    }
}

/// An undo of a tick: its steps and turn as they were.
pub fn untick(it: &mut Item, was: &Item) {
    let w = was.more.extra.as_deref();
    let Some(x) = it.more.extra.as_deref_mut() else {
        return;
    };
    if let (Some(s), Some(ws)) = (x.steps.as_mut(), w.and_then(|w| w.steps)) {
        s.done = ws.done;
        s.round = ws.round;
    }
    if let (Some(r), Some(wr)) = (x.rotate.as_mut(), w.and_then(|w| w.rotate.as_ref())) {
        r.turn = wr.turn;
    }
}

// ------------------------------------------------------------------ stars

/// Who holds the tick that `with` has and `without` lacks: the share of a
/// person added, else whoever ticked it off then.
pub fn tick_of(without: &Item, with: &Item) -> Option<By> {
    let shares = |i: &Item| -> Vec<Box<str>> {
        i.more
            .todo
            .as_deref()
            .map(|t| t.shares.iter().map(|s| s.person.clone()).collect())
            .unwrap_or_default()
    };
    let (a, b) = (shares(without), shares(with));
    if let Some(p) = b.iter().find(|p| !a.contains(p)) {
        return Some(super::by_person(p));
    }
    (with.done_at.is_some() && with.done_at != without.done_at)
        .then(|| with.done_by.clone())
        .flatten()
}

/// Gives a person the stars of a chore they did (`up`), or takes them back
/// (never below none); someone else than a person earns none.
pub(super) async fn stars(core: &Arc<Core>, list: &str, by: Option<&str>, it: &Item, up: bool) {
    let Some(n) = extra_of(it).and_then(|x| x.stars) else {
        return;
    };
    let Some(person) = by.and_then(|b| b.strip_prefix("person:")) else {
        return;
    };
    let value = {
        let mut l = lock(&core.lists);
        let x = l.more.lists.entry(list.to_owned()).or_default();
        let had = x.stars.get(person).copied().unwrap_or(0);
        let now = if up {
            had.saturating_add(u32::from(n))
        } else {
            had.saturating_sub(u32::from(n))
        };
        if now == had {
            return;
        }
        if now == 0 {
            x.stars.remove(person);
        } else {
            x.stars.insert(person.to_owned(), now);
        }
        json!(x.stars)
    };
    let list2 = list.to_owned();
    if let Err(e) = core
        .db
        .call(move |dbs| write_key(&dbs.home, &list2, "stars", &value))
        .await
    {
        tracing::warn!("keeping the stars of {list}: {e}");
    }
    super::shop::send_head(core, list);
}

/// In tests: a person earns stars on a list in memory, as a chore ticked off
/// gives them before its write ([`stars`]).
#[cfg(test)]
pub(crate) fn earned(core: &Core, list: &str, person: &str, n: u32) {
    let mut l = lock(&core.lists);
    let x = l.more.lists.entry(list.to_owned()).or_default();
    let had = x.stars.get(person).copied().unwrap_or(0);
    x.stars.insert(person.to_owned(), had.saturating_add(n));
}

/// In tests: a person's stars on a list as memory holds them now.
#[cfg(test)]
pub(crate) fn held_stars(core: &Core, list: &str, person: &str) -> u32 {
    lock(&core.lists)
        .more
        .lists
        .get(list)
        .and_then(|x| x.stars.get(person).copied())
        .unwrap_or(0)
}

/// Gives people stars on a list in one change of its stars (a power hunt's,
/// energy/hunt.rs), kept as a chore's are, so that who reads the counts is
/// decided as for any stars ([`for_reader`]). The change is written with
/// `with`'s writes in one transaction: both are kept, or neither and the
/// list's stars stay as they were. Then each person is told in their
/// language. A change that could not be kept is undone by taking the gifts
/// off again, so that stars earned meanwhile (a chore ticked off) stay.
pub(crate) async fn give_stars_to(
    core: &Arc<Core>,
    list: &str,
    gifts: &[(String, u32)],
    cause: &Cause,
    with: impl FnOnce(&Connection) -> Result<(), String> + Send + 'static,
) -> Result<(), ApiError> {
    // What each person was given in memory: a count already at its most
    // takes less, and only that comes off again.
    let mut added: Vec<(String, u32)> = Vec::with_capacity(gifts.len());
    let value = {
        let mut l = lock(&core.lists);
        let x = l.more.lists.entry(list.to_owned()).or_default();
        for (who, n) in gifts {
            let had = x.stars.get(who).copied().unwrap_or(0);
            let now = had.saturating_add(*n);
            x.stars.insert(who.clone(), now);
            added.push((who.clone(), now - had));
        }
        let value = if x.stars.is_empty() {
            Json::Null
        } else {
            json!(x.stars)
        };
        if x.is_empty() {
            l.more.lists.remove(list);
        }
        value
    };
    let list2 = list.to_owned();
    let written = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            write_key(&tx, &list2, "stars", &value)?;
            with(&tx)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await;
    if let Err(e) = written {
        let value = {
            let mut l = lock(&core.lists);
            let Some(x) = l.more.lists.get_mut(list) else {
                return Err(ApiError::internal(e));
            };
            for (who, n) in &added {
                let left = x.stars.get(who).copied().unwrap_or(0).saturating_sub(*n);
                if left == 0 {
                    x.stars.remove(who);
                } else {
                    x.stars.insert(who.clone(), left);
                }
            }
            let value = if x.stars.is_empty() {
                Json::Null
            } else {
                json!(x.stars)
            };
            if x.is_empty() {
                l.more.lists.remove(list);
            }
            value
        };
        // A chore's stars written meanwhile counted the gifts: the counts as
        // they are now go after it.
        let list2 = list.to_owned();
        if let Err(w) = core
            .db
            .call(move |dbs| write_key(&dbs.home, &list2, "stars", &value))
            .await
        {
            tracing::warn!("keeping the stars of {list}: {w}");
        }
        return Err(ApiError::internal(e));
    }
    super::shop::send_head(core, list);
    for (who, n) in gifts {
        let w = words(&language_of(core, who));
        super::shop::tell(
            core,
            list,
            who,
            &w.given.replace("{stars}", &n.to_string()),
            cause,
        );
    }
    Ok(())
}

/// The lists that have rewards, by id: those a power hunt offers its stars on.
pub(crate) fn with_rewards(core: &Core) -> Vec<String> {
    lock(&core.lists)
        .more
        .lists
        .iter()
        .filter(|(_, x)| !x.rewards.is_empty())
        .map(|(id, _)| id.clone())
        .collect()
}

// ------------------------------------------------------------------ a list's parts

/// A store, with the order of the list's sections in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub id: String,
    pub name: String,
    /// The list's sections in the order of a walk through this store;
    /// those left out follow in the list's order.
    #[serde(default)]
    pub order: Vec<String>,
}

/// When the items of a saved view are due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Window {
    /// Overdue.
    Late,
    /// By the end of today.
    Today,
    /// Within 7 days.
    Week,
    /// Within 30 days.
    Month,
    /// Without a date.
    Undated,
}

/// A saved view of a list: its items for someone, with tags, due when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub id: String,
    pub name: String,
    /// `me`, the person looking; a person's id; none: anyone.
    #[serde(default, rename = "for", skip_serializing_if = "Option::is_none")]
    pub whom: Option<String>,
    /// Items with any of them; none: any item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Window>,
}

/// A reward a person may ask for with their stars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reward {
    pub id: String,
    pub name: String,
    pub stars: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A reward asked for, waiting for someone who may configure the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub id: String,
    pub person: String,
    pub reward: String,
    pub at: i64,
}

/// A list's parts of More options held in memory, as `list.more` keeps them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListMore {
    pub stores: Vec<Store>,
    pub views: Vec<View>,
    pub rewards: Vec<Reward>,
    /// Each person's stars, by id.
    pub stars: BTreeMap<String, u32>,
    pub claims: Vec<Claim>,
}

impl ListMore {
    fn is_empty(&self) -> bool {
        *self == ListMore::default()
    }

    /// Reads them from `list.more`, each part that this program reads and
    /// within its limits.
    fn read(doc: &Json) -> ListMore {
        fn part<T: serde::de::DeserializeOwned>(doc: &Json, key: &str, max: usize) -> Vec<T> {
            doc.get(key)
                .and_then(|v| serde_json::from_value::<Vec<T>>(v.clone()).ok())
                .map(|mut v| {
                    v.truncate(max);
                    v
                })
                .unwrap_or_default()
        }
        ListMore {
            stores: part(doc, "stores", MAX_STORES),
            views: part(doc, "views", MAX_VIEWS),
            rewards: part(doc, "rewards", MAX_REWARDS),
            stars: doc
                .get("stars")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            claims: part(doc, "claims", MAX_CLAIMS),
        }
    }
}

/// What the lists hold for More options.
#[derive(Default)]
pub struct Held {
    /// The parts of lists that have them, by list.
    lists: HashMap<String, ListMore>,
    /// Items that left their list with a photo, and from when it goes: once
    /// no list holds the item (an undo brings it back for 30 s). As many as
    /// the photos of the homes, [`MAX_PHOTOS`] each.
    gone: Vec<(String, i64)>,
}

impl Held {
    /// A list is removed: its parts go, and its items' photos.
    pub(super) fn forget(&mut self, list: &str, items: &[Item], now: i64) {
        self.lists.remove(list);
        for it in items {
            if extra_of(it).is_some_and(|x| x.photo.is_some()) {
                self.gone.push((it.id.clone(), now));
            }
        }
    }
}

/// Writes a part of `list.more` whole, keeping the rest; null removes it.
fn write_key(conn: &Connection, list: &str, key: &str, value: &Json) -> Result<(), String> {
    let path = format!("$.{key}");
    if value.is_null() {
        conn.execute(
            "UPDATE list SET more = nullif(json_remove(more, ?2), '{}') WHERE device = ?1",
            params![list, path],
        )
    } else {
        conn.execute(
            "UPDATE list SET more = json_set(coalesce(more, '{}'), ?2, json(?3)) WHERE device = ?1",
            params![list, path, value.to_string()],
        )
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The value a part is kept as: null when it has nothing.
fn kept<T: Serialize>(v: &[T]) -> Json {
    if v.is_empty() { Json::Null } else { json!(v) }
}

/// Whom a list's stars and claims are put in its JSON for.
#[derive(Clone, Copy)]
pub enum Reader<'a> {
    /// The asker of a request, the person of a connection or of an
    /// assistant: what [`for_reader`] leaves them.
    Person(&'a Principal),
    /// Every person's: a building move, and the topic's one frame, which
    /// `ws.rs` passes through [`for_reader`] for each connection.
    All,
}

/// Leaves in a list's JSON (an object; anything else stays as it is) the
/// stars and claims its reader may see (api.md, "More options"): their own
/// count and the claims they made; every one to a reader who may configure
/// the list, administrators included; else none, the key absent as for
/// none. The one place that decides it, on every way they leave the core
/// to a person: the answers, the topic `list:<id>` and its first frame,
/// and the assistants' `read_list`.
pub(crate) fn for_reader(m: &Model, list: &str, reader: Reader<'_>, v: &mut Json) {
    let Reader::Person(p) = reader else {
        return;
    };
    if p.device_right(m, list) >= Right::Configure {
        return;
    }
    let Some(o) = v.as_object_mut() else {
        return;
    };
    let me = p.person.as_str();
    if let Some(n) = o.remove("stars").and_then(|s| s.get(me).cloned()) {
        o.insert(
            "stars".to_owned(),
            Json::Object([(me.to_owned(), n)].into_iter().collect()),
        );
    }
    if let Some(Json::Array(mut claims)) = o.remove("claims") {
        claims.retain(|c| c["person"] == me);
        if !claims.is_empty() {
            o.insert("claims".to_owned(), Json::Array(claims));
        }
    }
}

/// A list's parts in its JSON, with its items and on its topic, its stars
/// and claims as `reader` may see them.
pub(super) fn add_json(core: &Core, list: &str, v: &mut Json, reader: Reader<'_>) {
    let named = {
        let l = lock(&core.lists);
        let Some(x) = l.more.lists.get(list) else {
            return;
        };
        if !x.stores.is_empty() {
            v["stores"] = json!(x.stores);
        }
        if !x.views.is_empty() {
            v["views"] = json!(x.views);
        }
        if !x.rewards.is_empty() {
            v["rewards"] = json!(x.rewards);
        }
        if !x.stars.is_empty() {
            v["stars"] = json!(x.stars);
        }
        if !x.claims.is_empty() {
            v["claims"] = Json::Array(
                x.claims
                    .iter()
                    .map(|c| json!({ "id": c.id, "person": c.person, "reward": c.reward, "at": format_rfc3339(c.at) }))
                    .collect(),
            );
        }
        !x.stars.is_empty() || !x.claims.is_empty()
    };
    if named {
        for_reader(&lock(&core.model), list, reader, v);
    }
}

/// Changes a list's parts in memory and on disk (one key of `list.more`),
/// or leaves them as they were when that fails; then tells open pages.
async fn set_part(
    core: &Arc<Core>,
    list: &str,
    key: &'static str,
    change: impl FnOnce(&mut ListMore) -> Json,
) -> Result<(), ApiError> {
    let (value, before) = {
        let mut l = lock(&core.lists);
        let before = l.more.lists.get(list).cloned();
        let x = l.more.lists.entry(list.to_owned()).or_default();
        let value = change(x);
        if x.is_empty() {
            l.more.lists.remove(list);
        }
        (value, before)
    };
    let list2 = list.to_owned();
    if let Err(e) = core
        .db
        .call(move |dbs| write_key(&dbs.home, &list2, key, &value))
        .await
    {
        let mut l = lock(&core.lists);
        match before {
            Some(b) => l.more.lists.insert(list.to_owned(), b),
            None => l.more.lists.remove(list),
        };
        return Err(ApiError::internal(e));
    }
    super::shop::send_head(core, list);
    Ok(())
}

fn clean_name(field: &str, s: &str) -> Result<String, ApiError> {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = one.chars().count();
    if n == 0 || n > MAX_NAME || one.chars().any(char::is_control) {
        return Err(invalid(field, "a name of 1 to 40 characters"));
    }
    Ok(one)
}

/// Checks that names are each used once (trimmed, in any case).
fn once(names: &[&str]) -> Result<(), ApiError> {
    let mut seen = HashSet::new();
    for n in names {
        if !seen.insert(n.to_lowercase()) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "name_taken",
                format!("the list has one named {n}"),
            ));
        }
    }
    Ok(())
}

/// An id of a part: its prefix and up to 30 letters and digits.
fn id_ok(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}

fn id_or_new(field: &str, id: Option<String>, prefix: &str) -> Result<String, ApiError> {
    match id {
        Some(id) if id_ok(&id, prefix) => Ok(id),
        Some(_) => Err(invalid(field, "an id of this list's")),
        None => Ok(format!("{prefix}{}", homesm_base::ids::random(8))),
    }
}

fn icon_ok(field: &str, s: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(s) = s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.chars().count() > super::todo::MAX_ICON || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid(field, "an emoji or a sign of at most 16 characters"));
    }
    Ok(Some(s))
}

// ------------------------------------------------------------------ starting, and the timer

/// Reads the lists' parts (`list.more`) when the core starts, and removes
/// photos no item has.
pub(super) async fn start(core: &Arc<Core>) {
    let read: Result<Vec<(String, String)>, String> = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT device, more FROM list WHERE more IS NOT NULL")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await;
    let rows = read.unwrap_or_else(|e| {
        tracing::warn!("reading the lists' more options: {e}");
        Vec::new()
    });
    let keep: HashSet<String> = {
        let mut l = lock(&core.lists);
        for (list, more) in rows {
            if !l.items.contains_key(&list) {
                continue;
            }
            let Ok(doc) = serde_json::from_str::<Json>(&more) else {
                continue;
            };
            let x = ListMore::read(&doc);
            if !x.is_empty() {
                l.more.lists.insert(list, x);
            }
        }
        l.items
            .values()
            .flatten()
            .filter(|i| extra_of(i).is_some_and(|x| x.photo.is_some()))
            .map(|i| i.id.clone())
            .collect()
    };
    let dir = core.cfg.data_dir.join(PHOTOS);
    let swept = tokio::task::spawn_blocking(move || {
        let mut n = 0;
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) && std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
        n
    })
    .await
    .unwrap_or(0);
    if swept > 0 {
        tracing::info!("{swept} photos of lists' items no item has were removed");
    }
}

fn photo_path(core: &Core, item: &str) -> PathBuf {
    core.cfg.data_dir.join(PHOTOS).join(item)
}

/// Items left their list (removed, or folded away): their photos go once
/// no undo can bring them back.
pub(super) fn left(core: &Core, gone: &[Item]) {
    let until = now_ms() + UNDO_FOR + SECOND;
    let mut l = lock(&core.lists);
    for it in gone {
        if extra_of(it).is_some_and(|x| x.photo.is_some()) {
            l.more.gone.push((it.id.clone(), until));
        }
    }
}

/// What the lists' timer does for More options: gives each item that
/// rotates by the calendar to the person whose turn it is today, and
/// removes the photos of items gone. Answers when it is next needed.
pub(super) async fn tend(core: &Arc<Core>, now: i64) -> Option<i64> {
    let mut next: Option<i64> = None;
    // The lists with items that rotate by the calendar, each in its home's time.
    let rotating: Vec<String> = {
        let l = lock(&core.lists);
        l.items
            .iter()
            .filter(|(_, items)| {
                items.iter().any(|i| {
                    extra_of(i)
                        .and_then(|x| x.rotate.as_ref())
                        .is_some_and(|r| r.every != Every::Done)
                })
            })
            .map(|(id, _)| id.clone())
            .collect()
    };
    for list in rotating {
        let tz = core.device_time_zone(&list);
        let today = tz.local_day(now);
        let at = tz.at_day_time(today + 1, 0);
        next = Some(next.map_or(at, |n| n.min(at)));
        let (rows, olds) = {
            let mut l = lock(&core.lists);
            let Some(items) = l.items.get_mut(&list) else {
                continue;
            };
            let mut rows = Vec::new();
            let mut olds = Vec::new();
            for it in items.iter_mut() {
                let by_day = extra_of(it)
                    .and_then(|x| x.rotate.as_ref())
                    .is_some_and(|r| r.every != Every::Done);
                if !by_day || it.done {
                    continue;
                }
                let was = it.clone();
                if give_turn(it, today) {
                    olds.push(was);
                    rows.push(it.clone());
                }
            }
            (rows, olds)
        };
        if rows.is_empty() {
            continue;
        }
        if let Err(e) = super::save(core, &list, rows.clone(), olds).await {
            tracing::warn!("passing turns on {list}: {}", e.message);
            continue;
        }
        super::send_items(core, &list, super::items_json(core, &list, &rows));
    }
    // Photos of items gone, once no list holds them.
    let due: Vec<String> = {
        let mut l = lock(&core.lists);
        let held: HashSet<&str> = l.items.values().flatten().map(|i| i.id.as_str()).collect();
        let mut due = Vec::new();
        let mut wait = Vec::new();
        for (id, at) in &l.more.gone {
            if *at > now {
                wait.push((id.clone(), *at));
                next = Some(next.map_or(*at, |n| n.min(*at)));
            } else if !held.contains(id.as_str()) {
                due.push(id.clone());
            }
        }
        l.more.gone = wait;
        due
    };
    if !due.is_empty() {
        let paths: Vec<PathBuf> = due.iter().map(|id| photo_path(core, id)).collect();
        let _ = tokio::task::spawn_blocking(move || {
            for p in paths {
                let _ = std::fs::remove_file(p);
            }
        })
        .await;
    }
    next
}

// ------------------------------------------------------------------ a home moved

/// An item's document as a home's package carries it: without its photo,
/// which stays behind as people's pictures do.
pub fn packed(mut more: Json) -> Json {
    if let Some(x) = more.get_mut("extra").and_then(Json::as_object_mut) {
        x.remove("photo");
        if x.is_empty()
            && let Some(o) = more.as_object_mut()
        {
            o.remove("extra");
        }
    }
    more
}

/// An item's document with the people it names under new ids.
pub fn moved_item(more: &Json, id: impl Fn(&str) -> String) -> Json {
    let mut m = more.clone();
    if let Some(list) = m
        .get_mut("extra")
        .and_then(|x| x.get_mut("rotate"))
        .and_then(|r| r.get_mut("people"))
        .and_then(Json::as_array_mut)
    {
        for p in list.iter_mut() {
            if let Some(s) = p.as_str() {
                *p = json!(id(s));
            }
        }
    }
    m
}

/// A list's document as a home's package carries it: without the claims
/// waiting, as a trip to the shops stays behind.
pub fn packed_list(more: &mut serde_json::Map<String, Json>) {
    more.remove("claims");
}

/// A list's document with the people it names under new ids: their stars
/// and the saved views for one of them.
pub fn moved_list(more: &Json, id: impl Fn(&str) -> String) -> Json {
    let mut m = more.clone();
    if let Some(stars) = m.get_mut("stars").and_then(Json::as_object_mut) {
        let old = std::mem::take(stars);
        for (k, v) in old {
            stars.insert(id(&k), v);
        }
    }
    if let Some(views) = m.get_mut("views").and_then(Json::as_array_mut) {
        for v in views.iter_mut() {
            if let Some(p) = v
                .get("for")
                .and_then(Json::as_str)
                .filter(|p| *p != "me")
                .map(&id)
            {
                v["for"] = json!(p);
            }
        }
    }
    m
}

// ------------------------------------------------------------------ photos

fn find_item(l: &Lists, list: &str, item: &str) -> Option<Item> {
    l.items.get(list)?.iter().find(|i| i.id == item).cloned()
}

/// Sets or removes an item's photo version, as an item's change.
async fn set_photo(core: &Arc<Core>, list: &str, item: &str, photo: Option<i64>) -> Result<Item, ApiError> {
    let (now, before) = {
        let mut l = lock(&core.lists);
        let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
        let it = items
            .iter_mut()
            .find(|i| i.id == item)
            .ok_or_else(|| ApiError::not_found("item"))?;
        let before = it.clone();
        it.more.extra.get_or_insert_with(Box::default).photo = photo;
        tidy(&mut it.more);
        (it.clone(), before)
    };
    super::save(core, list, vec![now.clone()], vec![before]).await?;
    super::send_items(
        core,
        list,
        super::items_json(core, list, std::slice::from_ref(&now)),
    );
    Ok(now)
}

async fn photo_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
) -> R {
    may(&core, &p, &id, Right::See)?;
    let at = find_item(&lock(&core.lists), &id, &item)
        .and_then(|i| extra_of(&i).and_then(|x| x.photo))
        .ok_or_else(|| ApiError::not_found("photo"))?;
    let path = photo_path(&core, &item);
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .map_err(|_| ApiError::not_found("photo"))?;
    let kind = crate::pictures::kind_of(&bytes).unwrap_or("image/webp");
    let mut r = Response::new(RawBody::from(bytes));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    // Its address names its version: a new photo has a new address.
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("\"{at:x}\"")) {
        h.insert(header::ETAG, v);
    }
    Ok(r)
}

async fn photo_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
    crate::api::Raw(body): crate::api::Raw,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    if body.len() > crate::pictures::MAX_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "a photo is at most 64 KiB: a small square, as the page makes it",
        ));
    }
    if crate::pictures::kind_of(&body).is_none() {
        return Err(invalid("/", "a WebP, JPEG or PNG picture"));
    }
    let home = home_of(&core, &id);
    let of_home: Vec<String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == super::MODULE && d.home == home)
        .map(|d| d.id.clone())
        .collect();
    {
        let l = lock(&core.lists);
        let it = find_item(&l, &id, &item).ok_or_else(|| ApiError::not_found("item"))?;
        let others = of_home
            .iter()
            .filter_map(|x| l.items.get(x))
            .flatten()
            .filter(|i| i.id != it.id && extra_of(i).is_some_and(|x| x.photo.is_some()))
            .count();
        if others >= MAX_PHOTOS {
            return Err(limit("at most 200 photos in a home's lists"));
        }
    }
    let path = photo_path(&core, &item);
    let bytes = body.to_vec();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        match (path.parent(), path.file_name().and_then(|n| n.to_str())) {
            (Some(dir), Some(name)) => homesm_modkit::files::write(dir, name, &bytes),
            _ => Err(std::io::ErrorKind::InvalidInput.into()),
        }
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?
    .map_err(|e| ApiError::internal(format!("keeping the photo: {e}")))?;
    let it = match set_photo(&core, &id, &item, Some(now_ms())).await {
        Ok(it) => it,
        Err(e) => {
            let _ = std::fs::remove_file(photo_path(&core, &item));
            return Err(e);
        }
    };
    answer(StatusCode::OK, super::one_json(&core, &id, &it))
}

async fn photo_delete(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let it = set_photo(&core, &id, &item, None).await?;
    let path = photo_path(&core, &item);
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(path)).await;
    answer(StatusCode::OK, super::one_json(&core, &id, &it))
}

// ------------------------------------------------------------------ stores and views

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreNew {
    id: Option<String>,
    name: String,
    #[serde(default)]
    order: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoresChange {
    stores: Vec<StoreNew>,
}

async fn stores_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<StoresChange>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    if b.stores.len() > MAX_STORES {
        return Err(invalid("/stores", "at most 10 stores"));
    }
    let sections: Vec<String> = super::shop::sections_of(&lock(&core.lists), &id)
        .into_iter()
        .map(|s| s.id)
        .collect();
    let mut out: Vec<Store> = Vec::new();
    for (i, s) in b.stores.into_iter().enumerate() {
        let at = |f: &str| format!("/stores/{i}/{f}");
        let sid = id_or_new(&at("id"), s.id, "st_")?;
        if out.iter().any(|x| x.id == sid) {
            return Err(invalid(at("id"), "each store once"));
        }
        let name = clean_name(&at("name"), &s.name)?;
        if s.order.len() > MAX_ORDER {
            return Err(invalid(at("order"), "at most 30 sections"));
        }
        let mut order: Vec<String> = Vec::new();
        for (k, x) in s.order.into_iter().enumerate() {
            if !sections.contains(&x) || order.contains(&x) {
                return Err(invalid(
                    format!("/stores/{i}/order/{k}"),
                    "each of the list's sections once",
                ));
            }
            order.push(x);
        }
        out.push(Store { id: sid, name, order });
    }
    once(&out.iter().map(|s| s.name.as_str()).collect::<Vec<_>>())?;
    set_part(&core, &id, "stores", |x| {
        x.stores = out;
        kept(&x.stores)
    })
    .await?;
    head(&core, &p, &id)
}

/// A store given for a trip is one of the list's.
pub(super) fn check_store(l: &Lists, list: &str, store: Option<&str>) -> Result<(), ApiError> {
    match store {
        Some(s)
            if !l
                .more
                .lists
                .get(list)
                .is_some_and(|x| x.stores.iter().any(|t| t.id == s)) =>
        {
            Err(invalid("/store", "one of the list's stores"))
        }
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewNew {
    id: Option<String>,
    name: String,
    #[serde(rename = "for")]
    whom: Option<String>,
    #[serde(default)]
    tags: Vec<Json>,
    due: Option<Window>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewsChange {
    views: Vec<ViewNew>,
}

async fn views_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ViewsChange>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    if b.views.len() > MAX_VIEWS {
        return Err(invalid("/views", "at most 10 saved views"));
    }
    let home = home_of(&core, &id);
    let mut out: Vec<View> = Vec::new();
    for (i, v) in b.views.into_iter().enumerate() {
        let at = |f: &str| format!("/views/{i}/{f}");
        let vid = id_or_new(&at("id"), v.id, "vw_")?;
        if out.iter().any(|x| x.id == vid) {
            return Err(invalid(at("id"), "each view once"));
        }
        let name = clean_name(&at("name"), &v.name)?;
        if let Some(w) = &v.whom
            && w != "me"
            && !of_home(&lock(&core.model), &home, w)
        {
            return Err(invalid(at("for"), "me, or a person of this home"));
        }
        let tags = clean_tags(&at("tags"), &v.tags)?;
        out.push(View {
            id: vid,
            name,
            whom: v.whom,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            due: v.due,
        });
    }
    once(&out.iter().map(|s| s.name.as_str()).collect::<Vec<_>>())?;
    set_part(&core, &id, "views", |x| {
        x.views = out;
        kept(&x.views)
    })
    .await?;
    head(&core, &p, &id)
}

/// The list without its items, with its sections and parts: as the topic
/// sends it to the asker.
fn head(core: &Core, p: &Principal, list: &str) -> R {
    let mut v = list_json(core, list).ok_or_else(|| ApiError::not_found("list"))?;
    v["sections"] = json!(super::shop::sections_of(&lock(&core.lists), list));
    add_json(core, list, &mut v, Reader::Person(p));
    answer(StatusCode::OK, v)
}

// ------------------------------------------------------------------ rewards

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RewardNew {
    id: Option<String>,
    name: String,
    stars: u32,
    icon: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RewardsChange {
    rewards: Vec<RewardNew>,
}

async fn rewards_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<RewardsChange>,
) -> R {
    may(&core, &p, &id, Right::Configure)?;
    if b.rewards.len() > MAX_REWARDS {
        return Err(invalid("/rewards", "at most 20 rewards"));
    }
    let mut out: Vec<Reward> = Vec::new();
    for (i, r) in b.rewards.into_iter().enumerate() {
        let at = |f: &str| format!("/rewards/{i}/{f}");
        let rid = id_or_new(&at("id"), r.id, "rw_")?;
        if out.iter().any(|x| x.id == rid) {
            return Err(invalid(at("id"), "each reward once"));
        }
        if !(1..=MAX_REWARD_STARS).contains(&r.stars) {
            return Err(invalid(at("stars"), "1 to 999 stars"));
        }
        out.push(Reward {
            id: rid,
            name: clean_name(&at("name"), &r.name)?,
            stars: r.stars,
            icon: icon_ok(&at("icon"), r.icon)?,
        });
    }
    once(&out.iter().map(|s| s.name.as_str()).collect::<Vec<_>>())?;
    // Claims of a reward that is gone go with it.
    let claims = {
        let l = lock(&core.lists);
        l.more
            .lists
            .get(&id)
            .map(|x| x.claims.clone())
            .unwrap_or_default()
    };
    let left: Vec<Claim> = claims
        .iter()
        .filter(|c| out.iter().any(|r| r.id == c.reward))
        .cloned()
        .collect();
    if left.len() != claims.len() {
        set_part(&core, &id, "claims", |x| {
            x.claims = left;
            kept(&x.claims)
        })
        .await?;
    }
    set_part(&core, &id, "rewards", |x| {
        x.rewards = out;
        kept(&x.rewards)
    })
    .await?;
    head(&core, &p, &id)
}

/// The people of a list's home who may configure it, but one.
fn approvers(core: &Core, list: &str, but: &str) -> Vec<String> {
    let m = lock(&core.model);
    let Some(home) = m.device_home(list).map(str::to_owned) else {
        return Vec::new();
    };
    m.people
        .values()
        .filter(|p| {
            p.id != but
                && crate::building::rights_in(&m, p, &home)
                    .is_some_and(|r| m.right_of(Some(p.id.as_str()), &r, list) >= Right::Configure)
        })
        .map(|p| p.id.clone())
        .collect()
}

fn person_name(core: &Core, id: &str) -> String {
    lock(&core.model)
        .people
        .get(id)
        .map(|p| p.name.clone())
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimNew {
    /// The person asking, chosen on a wall panel by its own person or named
    /// by one who may configure the list; else the one signed in.
    who: Option<String>,
}

async fn claim_post(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, reward)): Path<(String, String)>,
    Body(b): Body<ClaimNew>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let configures = may(&core, &p, &id, Right::Configure).is_ok();
    let person = match b.who {
        Some(w) if w != p.person => {
            // The home first: `home_of` takes the model's lock itself.
            let home = home_of(&core, &id);
            if configures {
                // One who may configure the list names anyone of the home.
                if !of_home(&lock(&core.model), &home, &w) {
                    return Err(invalid("/who", "a person of this home"));
                }
            } else {
                // Anyone else only from a wall panel's own person, and only a
                // child of the home whom the panel's person sees, as a wish
                // and the power hunt name one: a phone does not ask in a
                // sibling's name, nor a panel in a parent's.
                let panel = crate::panels::people_of(&core, &p.home).await.contains(&p.person);
                let m = lock(&core.model);
                let child = of_home(&m, &home, &w)
                    && crate::calendars::kids::is_child(&m, &home, &w)
                    && crate::api::listed(&m, &p, true, &w);
                if !panel || !child {
                    return Err(ApiError::forbidden(
                        "only a wall panel's own person names someone else, a child of the home it sees; or one who may configure the list",
                    ));
                }
            }
            w
        }
        _ => p.person.clone(),
    };
    // Someone else's count is said only to one who may configure the list,
    // so that a sibling's picture tried on a wall panel does not read it.
    let counts = person == p.person || configures;
    let now = now_ms();
    let claim = Claim {
        id: homesm_base::ids::new("cl_"),
        person: person.clone(),
        reward: reward.clone(),
        at: now,
    };
    let r = {
        let l = lock(&core.lists);
        let x = l.more.lists.get(&id);
        let r = x
            .and_then(|x| x.rewards.iter().find(|r| r.id == reward))
            .cloned()
            .ok_or_else(|| ApiError::not_found("reward"))?;
        let x = x.cloned().unwrap_or_default();
        if x.claims.iter().any(|c| c.person == person && c.reward == reward) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "claim_waiting",
                "this reward is asked for already",
            ));
        }
        if x.claims.len() >= MAX_CLAIMS {
            return Err(limit("at most 20 rewards waiting on a list"));
        }
        let waiting: u32 = x
            .claims
            .iter()
            .filter(|c| c.person == person)
            .filter_map(|c| x.rewards.iter().find(|r| r.id == c.reward))
            .map(|r| r.stars)
            .sum();
        let has = x.stars.get(&person).copied().unwrap_or(0);
        if has < waiting.saturating_add(r.stars) {
            let said = if counts {
                format!(
                    "{} stars are needed, {} are there",
                    r.stars,
                    has.saturating_sub(waiting)
                )
            } else {
                "not enough stars yet".to_owned()
            };
            return Err(ApiError::new(StatusCode::CONFLICT, "too_few_stars", said));
        }
        r
    };
    set_part(&core, &id, "claims", |x| {
        x.claims.push(claim);
        kept(&x.claims)
    })
    .await?;
    let name = person_name(&core, &person);
    let cause = Cause::new(CauseBy::Person, &person);
    for a in approvers(&core, &id, &person) {
        let w = words(&language_of(&core, &a));
        let message = w
            .claim
            .replace("{who}", &name)
            .replace("{reward}", &r.name)
            .replace("{stars}", &r.stars.to_string());
        super::shop::tell(&core, &id, &a, &message, &cause);
    }
    head(&core, &p, &id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimAnswer {
    approve: bool,
}

async fn claim_answer(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, claim)): Path<(String, String)>,
    Body(b): Body<ClaimAnswer>,
) -> R {
    may(&core, &p, &id, Right::See)?;
    let (c, reward) = {
        let l = lock(&core.lists);
        let x = l.more.lists.get(&id);
        let c = x
            .and_then(|x| x.claims.iter().find(|c| c.id == claim))
            .cloned()
            .ok_or_else(|| ApiError::not_found("claim"))?;
        let reward = x
            .and_then(|x| x.rewards.iter().find(|r| r.id == c.reward))
            .cloned();
        (c, reward)
    };
    // Someone who may configure the list answers; the one who asked may take it back.
    let configures = may(&core, &p, &id, Right::Configure).is_ok();
    if !configures && !(c.person == p.person && !b.approve) {
        return Err(ApiError::forbidden(
            "only someone who may configure the list gives a reward",
        ));
    }
    let stars = reward.as_ref().map_or(0, |r| r.stars);
    let approve = b.approve && reward.is_some();
    set_part(&core, &id, "claims", |x| {
        x.claims.retain(|k| k.id != claim);
        kept(&x.claims)
    })
    .await?;
    if approve {
        let person = c.person.clone();
        set_part(&core, &id, "stars", |x| {
            let had = x.stars.get(&person).copied().unwrap_or(0);
            match had.saturating_sub(stars) {
                0 => x.stars.remove(&person),
                n => x.stars.insert(person.clone(), n),
            };
            json!(x.stars)
        })
        .await?;
    }
    if c.person != p.person
        && let Some(r) = &reward
    {
        let w = words(&language_of(&core, &c.person));
        let message = if approve { w.approved } else { w.declined }
            .replace("{reward}", &r.name)
            .replace("{stars}", &r.stars.to_string());
        super::shop::tell(&core, &id, &c.person, &message, &p.cause());
    }
    head(&core, &p, &id)
}

// ------------------------------------------------------------------ templates

/// An item of a template: what an item added from it has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateItem {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub important: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
}

/// A template: a list of items to start a list from, such as a packing list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub items: Vec<TemplateItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateNew {
    name: String,
    items: Vec<TemplateItem>,
}

/// Checks a template's items as the fields of a new item are checked.
fn checked_items(m: &Model, home: &str, items: Vec<TemplateItem>) -> Result<Vec<TemplateItem>, ApiError> {
    if items.len() > MAX_TEMPLATE_ITEMS {
        return Err(invalid("/items", "at most 100 items"));
    }
    let mut out = Vec::new();
    for (i, it) in items.into_iter().enumerate() {
        let at = |f: &str| format!("/items/{i}/{f}");
        let text = super::clean_text(&at("text"), &it.text)?;
        let quantity = match &it.quantity {
            None => None,
            Some(q) => super::shop::Given::read(&Some(json!(q)), &None)
                .map_err(|_| invalid(at("quantity"), "a quantity of at most 20 characters"))?
                .quantity
                .flatten(),
        };
        let icon = it.icon.clone().map(Json::String);
        let part = it.part.clone().map(Json::String);
        super::todo::Change::read(
            m,
            home,
            super::todo::Raw {
                icon: icon.as_ref(),
                part: part.as_ref(),
                ..super::todo::Raw::default()
            },
        )
        .map_err(|e| invalid(at("icon"), &e.message))?;
        let tags = clean_tags(
            &at("tags"),
            &it.tags.iter().cloned().map(Json::String).collect::<Vec<_>>(),
        )?;
        if it.stars.is_some_and(|s| s == 0 || s > MAX_STARS) {
            return Err(invalid(at("stars"), "1 to 10 stars"));
        }
        let price = it
            .price
            .map(|p| read_price(&at("price"), &json!(p)).map(price_number))
            .transpose()?;
        out.push(TemplateItem {
            text,
            quantity,
            section: it.section.filter(|s| !s.is_empty()),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            important: it.important,
            icon: it.icon.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            part: it.part,
            stars: it.stars,
            price,
        });
    }
    Ok(out)
}

/// A list's templates, read from disk.
fn read_templates(conn: &Connection, list: &str) -> Result<Vec<Template>, String> {
    let doc: Option<String> = conn
        .query_row(
            "SELECT json_extract(more, '$.templates') FROM list WHERE device = ?1",
            params![list],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    Ok(doc
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default())
}

/// Every template of the lists the person sees in their home: each with its
/// list and how many items it has.
async fn templates_all(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let ids: Vec<String> = super::todo::lists_of(&core, &p)
        .iter()
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    let all = core
        .db
        .call(move |dbs| {
            let mut out = Vec::new();
            for id in &ids {
                for t in read_templates(&dbs.home, id)? {
                    out.push(json!({ "list": id, "id": t.id, "name": t.name, "items": t.items.len() }));
                }
            }
            Ok(out)
        })
        .await?;
    answer(StatusCode::OK, Json::Array(all))
}

async fn template_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, tp)): Path<(String, String)>,
) -> R {
    may(&core, &p, &id, Right::See)?;
    let list = id.clone();
    let t = core
        .db
        .call(move |dbs| read_templates(&dbs.home, &list))
        .await?
        .into_iter()
        .find(|t| t.id == tp)
        .ok_or_else(|| ApiError::not_found("template"))?;
    answer(StatusCode::OK, json!(t))
}

/// Adds, replaces (`tp` given) or removes (`new` none) a template; answers it.
async fn set_template(
    core: &Arc<Core>,
    p: &Principal,
    list: &str,
    tp: Option<String>,
    new: Option<TemplateNew>,
) -> Result<Option<Template>, ApiError> {
    may(core, p, list, Right::Control)?;
    let t = match new {
        None => None,
        Some(n) => {
            let items = checked_items(&lock(&core.model), &p.home, n.items)?;
            Some(Template {
                id: tp.clone().unwrap_or_else(|| homesm_base::ids::new("tp_")),
                name: clean_name("/name", &n.name)?,
                items,
            })
        }
    };
    let (list2, t2) = (list.to_owned(), t.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let mut all = read_templates(&tx, &list2)?;
            let at = tp.as_ref().and_then(|tp| all.iter().position(|x| x.id == *tp));
            if tp.is_some() && at.is_none() {
                return Err("no such template".to_owned());
            }
            match (t2, at) {
                (Some(t), Some(i)) => {
                    if let Some(x) = all.get_mut(i) {
                        *x = t;
                    }
                }
                (Some(t), None) => {
                    if all.len() >= MAX_TEMPLATES {
                        return Err("limit".to_owned());
                    }
                    all.push(t);
                }
                (None, Some(i)) => {
                    all.remove(i);
                }
                (None, None) => {}
            }
            if all.iter().enumerate().any(|(i, a)| {
                all.iter()
                    .skip(i + 1)
                    .any(|b| b.name.to_lowercase() == a.name.to_lowercase())
            }) {
                return Err("name".to_owned());
            }
            write_key(&tx, &list2, "templates", &kept(&all))?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await
        .map_err(|e: String| match e.as_str() {
            "no such template" => ApiError::not_found("template"),
            "limit" => limit("at most 10 templates on a list"),
            "name" => ApiError::new(
                StatusCode::CONFLICT,
                "name_taken",
                "the list has a template of this name",
            ),
            _ => ApiError::internal(e),
        })?;
    Ok(t)
}

async fn template_add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<TemplateNew>,
) -> R {
    let t = set_template(&core, &p, &id, None, Some(b)).await?;
    answer(StatusCode::CREATED, json!(t))
}

async fn template_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, tp)): Path<(String, String)>,
    Body(b): Body<TemplateNew>,
) -> R {
    let t = set_template(&core, &p, &id, Some(tp), Some(b)).await?;
    answer(StatusCode::OK, json!(t))
}

async fn template_delete(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, tp)): Path<(String, String)>,
) -> R {
    set_template(&core, &p, &id, Some(tp), None).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FillNew {
    /// The list whose template it is; none: this list.
    list: Option<String>,
    template: Option<String>,
    /// Items given in place of a template (one of the UI's own).
    items: Option<Vec<TemplateItem>>,
}

/// Adds a template's items to a list, each as the add field adds it: one
/// the list has stays, one ticked off or remembered comes back.
async fn fill(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<FillNew>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let items = match (b.template, b.items) {
        (Some(tp), None) => {
            let from = b.list.unwrap_or_else(|| id.clone());
            may(&core, &p, &from, Right::See)?;
            core.db
                .call(move |dbs| read_templates(&dbs.home, &from))
                .await?
                .into_iter()
                .find(|t| t.id == tp)
                .ok_or_else(|| ApiError::not_found("template"))?
                .items
        }
        (None, Some(items)) if b.list.is_none() => checked_items(&lock(&core.model), &p.home, items)?,
        _ => return Err(invalid("/", "a template, or items")),
    };
    let act = act_of(&core, &p, None, None).await?;
    let sections: Vec<String> = super::shop::sections_of(&lock(&core.lists), &id)
        .into_iter()
        .map(|s| s.id)
        .collect();
    let mut added = Vec::new();
    let mut skipped = 0;
    for (i, t) in items.iter().enumerate() {
        let given = super::shop::Given {
            quantity: t.quantity.clone().map(Some),
            section: t.section.clone().filter(|s| sections.contains(s)).map(Some),
        };
        let (mut it, how) =
            match super::add_item(&core, &id, &t.text, None, given, &act, Some(p.cause())).await {
                Ok(x) => x,
                Err(e) if e.status == StatusCode::TOO_MANY_REQUESTS => {
                    skipped = items.len() - i;
                    break;
                }
                Err(e) => return Err(e),
            };
        let change = ItemChange {
            important: t.important.then_some(true),
            icon: t.icon.clone().map(Json::String),
            part: t.part.clone().map(Json::String),
            tags: (!t.tags.is_empty()).then(|| json!(t.tags)),
            stars: t.stars.map(|s| json!(s)),
            price: t.price.map(|x| json!(x)),
            ..ItemChange::default()
        };
        let sets = change.important.is_some()
            || change.icon.is_some()
            || change.part.is_some()
            || change.tags.is_some()
            || change.stars.is_some()
            || change.price.is_some();
        if sets && how != Added::There {
            it = super::change_item(&core, &id, &it.id, change, &act, false, Some(p.cause()))
                .await?
                .0;
        }
        added.push(super::one_json(&core, &id, &it));
    }
    answer(StatusCode::OK, json!({ "items": added, "skipped": skipped }))
}

// ------------------------------------------------------------------ the API

pub(super) fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route(
            "/lists/{id}/items/{item}/photo",
            get(photo_get).put(photo_put).delete(photo_delete),
        )
        .route("/lists/{id}/stores", axum::routing::put(stores_put))
        .route("/lists/{id}/views", axum::routing::put(views_put))
        .route("/lists/{id}/rewards", axum::routing::put(rewards_put))
        .route("/lists/{id}/rewards/{reward}/claim", post(claim_post))
        .route("/lists/{id}/claims/{claim}", post(claim_answer))
        .route("/lists/templates", get(templates_all))
        .route("/lists/{id}/templates", post(template_add))
        .route(
            "/lists/{id}/templates/{template}",
            get(template_get).put(template_put).delete(template_delete),
        )
        .route("/lists/{id}/fill", post(fill))
}
