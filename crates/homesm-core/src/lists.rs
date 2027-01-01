//! Lists: the home's shopping lists, to-do lists and lists of chores
//! (architecture.md, "The home model" and A55; docs/contracts/api.md,
//! "Lists kept in HomeSM"; docs/contracts/capabilities.md, "Lists and this
//! machine").
//!
//! Each list is a device of a module named `lists` that has no process, with
//! one part and the capability `list`: its values count the items to do and
//! the items due, and an item added, ticked off, removed or falling due is an
//! event with the item's text and who did it. So a list has a room and
//! rights like any device, rules use it through its commands and events, and
//! removing the device removes the list. A list's kind and whether it is its
//! kind's default are in `home.db` (`list`), its items in `list_item`,
//! written before a change is confirmed and held in memory in their order;
//! an item ticked off folds away after 7 days, or at "Remove what is done",
//! into what the list remembers (`list_remembered`), which is read when asked
//! for. Adding a text the list has ticked off or remembers brings that back.
//! A tick and a removal can be undone for 30 s from what is held here. One
//! task sleeps until the next item falls due (and its reminder), the next
//! one folds away, the next undo ends or the next shopping trip ends by
//! itself. The shopping list's own parts (quantities, sections, "I'm going
//! shopping") are in [`shop`]; what to-do lists and chores add to an item
//! (who it is for, on every kind of list; repeating in place, a note on
//! disk, reminders, Today and Mine) in [`todo`]; what assistants and chats
//! read and add, and a list written out to a file and brought in, in
//! [`out`]; what a person sets up with More options (steps, tags, stars and
//! rewards, turns, prices, photos, stores, saved views, templates) in
//! [`more`].

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{
    DAY, MINUTE, SECOND, civil_from_days, days_from_civil, days_in_month, format_rfc3339, now_ms,
    parse_duration, parse_rfc3339,
};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol as proto;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal};
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::Right;
use crate::ops::Op;

pub const MODULE: &str = "lists";
/// Lists in all.
pub const MAX_LISTS: usize = 50;
/// Items on one list, those folded away not counted.
pub const MAX_ITEMS: usize = 500;
/// Characters in an item's text.
pub const MAX_TEXT: usize = 200;
/// Characters in a list's name.
const MAX_NAME: usize = 60;
/// Rows a home's lists remember together; the least recently used go first.
pub const MAX_REMEMBERED: usize = 2_000;
/// An item ticked off folds away this long after it was ticked off.
pub const FOLD_AFTER: i64 = 7 * DAY;
/// How long an undo is kept.
pub const UNDO_FOR: i64 = 30 * SECOND;
/// Undos kept at once; the oldest goes first.
const MAX_UNDOS: usize = 64;
/// The gap between two items' positions, so that a move writes one item.
const GAP: i64 = 1024;
/// A failed folding away is tried again this long after.
const FOLD_RETRY: i64 = 10 * MINUTE;
const CAP: &str = "list";
const PART: &str = "main";

// ------------------------------------------------------------------ kinds

/// What a list is for: it chooses the list's view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Shopping,
    Todo,
    Chores,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Shopping, Kind::Todo, Kind::Chores];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Shopping => "shopping",
            Kind::Todo => "todo",
            Kind::Chores => "chores",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// A list named like a shopping list is one; any other is a to-do list.
    pub fn by_name(name: &str) -> Kind {
        let n = name.to_lowercase();
        // By the word in any of the languages: "Shopping", "Wocheneinkauf", "Compras".
        let shopping =
            homesm_words::in_any(|text| text(words::SHOPPING).split_whitespace().any(|w| n.contains(w)));
        if shopping { Kind::Shopping } else { Kind::Todo }
    }
}

/// A list's own settings, as `list` keeps them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Settings {
    kind: Kind,
    /// Chosen as its kind's default in its home.
    chosen: bool,
}

// ------------------------------------------------------------------ items

/// When an item falls due.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Due {
    /// A local day (days since 1970): it falls due when the day begins.
    Date(i64),
    /// An instant, ms since 1970 UTC.
    At(i64),
}

impl Due {
    /// Reads `2026-11-08` or an RFC 3339 instant.
    pub fn parse(s: &str) -> Option<Due> {
        let b = s.as_bytes();
        if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
            let num = |r: std::ops::Range<usize>| -> Option<i64> {
                let p = s.get(r)?;
                p.bytes().all(|c| c.is_ascii_digit()).then(|| p.parse().ok())?
            };
            let (y, m, d) = (num(0..4)?, num(5..7)? as u32, num(8..10)? as u32);
            if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
                return None;
            }
            return Some(Due::Date(days_from_civil(y, m, d)));
        }
        parse_rfc3339(s).map(Due::At)
    }

    pub fn text(&self) -> String {
        match self {
            Due::Date(d) => {
                let (y, m, dd) = civil_from_days(*d);
                format!("{y:04}-{m:02}-{dd:02}")
            }
            Due::At(t) => format_rfc3339(*t),
        }
    }

    /// The moment it falls due, in the home's time zone.
    pub fn moment(&self, tz: &TimeZone) -> i64 {
        match self {
            Due::Date(d) => tz.at_day_time(*d, 0),
            Due::At(t) => *t,
        }
    }
}

/// Who did something to an item, as `list_item` keeps it: `person:<id>`,
/// `panel:<id>:<its name then>`, `rule:<id>`, `routine:<id>` or
/// `scene:<id>`.
pub type By = Box<str>;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub text: String,
    pub done: bool,
    pub due: Option<Due>,
    pub added: i64,
    pub added_by: Option<By>,
    pub done_at: Option<i64>,
    pub done_by: Option<By>,
    /// Its place in the list's order, the smallest first.
    pub position: i64,
    /// When its text, due date or done mark last changed.
    pub changed: i64,
    pub more: More,
}

/// An item's fields beyond those every item has, each optional, kept in
/// `list_item.more` as one JSON object: a field added here changes no table
/// and no format of `home.db`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct More {
    // The shopping list: how much and which section (`shop`,
    // boxed: an item without them costs one pointer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shop: Option<Box<shop::ShopFields>>,
    // To-do and chores (lists/todo.rs): who it is for (on every kind of
    // list), how it repeats,
    // Important, an icon and a part of the day; and whether it has a note,
    // which stays on disk (`$.note`, kept by [`write_items`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo: Option<Box<todo::Todo>>,
    #[serde(default, rename = "note", deserialize_with = "todo::noted", skip_serializing)]
    pub noted: bool,
    // More options (lists/more.rs): steps (counted here, kept on disk
    // as `$.steps`, kept by [`write_items`]), tags, shown from, stars, a
    // rotation, a price and a photo's version (the photo is a file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Box<more::Extra>>,
}

impl More {
    /// As `list_item.more` keeps it: nothing when it has nothing.
    fn text(&self) -> Option<String> {
        (*self != More::default())
            .then(|| serde_json::to_string(self).ok())
            .flatten()
    }

    fn read(s: Option<&str>) -> More {
        s.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
    }
}

impl Item {
    /// As the API answers it; `who` says who did something.
    fn json(&self, who: &dyn Fn(&str) -> Json) -> Json {
        let mut v = json!({
            "id": self.id, "text": self.text, "done": self.done,
            "added": format_rfc3339(self.added), "position": self.position,
        });
        if let Some(d) = &self.due {
            v["due"] = json!(d.text());
        }
        if let Some(b) = &self.added_by {
            v["added_by"] = who(b);
        }
        if let Some(t) = self.done_at {
            v["done_at"] = json!(format_rfc3339(t));
        }
        if let Some(b) = &self.done_by {
            v["done_by"] = who(b);
        }
        shop::item_json(&self.more, &mut v);
        todo::json_into(&self.more, &mut v);
        more::item_json(&self.more, &mut v);
        v
    }
}

/// A text a list remembers, as `list_remembered` keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct Remembered {
    pub text: String,
    /// The section and the quantity it had last, when it had them.
    pub section: Option<String>,
    pub quantity: Option<String>,
    /// How many times it was ticked off and folded away.
    pub uses: i64,
    /// When it was last ticked off.
    pub last: i64,
}

/// What one undo puts back.
#[derive(Debug, Clone)]
enum Undone {
    /// A tick: the item as it was before it.
    Tick(Item),
    /// Items removed, and the rows the list remembers as they were before,
    /// by their key (none: there was no row); and their notes, by item,
    /// and their steps, by item.
    Removed(
        Vec<Item>,
        Vec<(String, Option<Remembered>)>,
        Vec<(String, String)>,
        Vec<(String, String)>,
    ),
}

#[derive(Debug)]
struct Undo {
    token: String,
    list: String,
    until: i64,
    undone: Undone,
}

/// Every list's items and settings.
#[derive(Default)]
pub struct Lists {
    /// Items by the list's device id, by position.
    items: HashMap<String, Vec<Item>>,
    settings: HashMap<String, Settings>,
    /// Items due up to this moment have had their `item_due`.
    checked_until: i64,
    /// Undos waiting, the oldest first.
    undos: VecDeque<Undo>,
    /// After a folding away failed: not again before this moment.
    fold_from: i64,
    /// The lists with sections of their own or a trip, by device id.
    shop: HashMap<String, shop::ListShop>,
    /// The family told of a trip, (list, person, when), within the
    /// last hour ([`shop::FAMILY_AGAIN`]), at most [`shop::MAX_TOLD`].
    told: VecDeque<(String, String, i64)>,
    /// The lists' parts of More options, and photos of items gone.
    more: more::Held,
}

impl Lists {
    /// Items to do, and those of them that are due at `now`.
    fn counts(&self, list: &str, now: i64, tz: &TimeZone) -> (usize, usize) {
        let items = self.items.get(list).map(Vec::as_slice).unwrap_or(&[]);
        let open: Vec<&Item> = items.iter().filter(|i| !i.done).collect();
        let due = open
            .iter()
            .filter(|i| i.due.is_some_and(|d| d.moment(tz) <= now))
            .count();
        (open.len(), due)
    }

    /// Keeps what undoes a change for [`UNDO_FOR`]; answers its token.
    fn keep(&mut self, list: &str, undone: Undone, now: i64) -> String {
        self.undos.retain(|u| u.until > now);
        while self.undos.len() >= MAX_UNDOS {
            self.undos.pop_front();
        }
        let token = homesm_base::ids::new("un_");
        self.undos.push_back(Undo {
            token: token.clone(),
            list: list.to_owned(),
            until: now + UNDO_FOR,
            undone,
        });
        token
    }

    /// What an undo of this list puts back, while it is kept.
    fn take(&mut self, list: &str, token: &str, now: i64) -> Option<Undone> {
        self.undos.retain(|u| u.until > now);
        let i = self
            .undos
            .iter()
            .position(|u| u.token == token && u.list == list)?;
        self.undos.remove(i).map(|u| u.undone)
    }
}

/// The position after the last item.
fn last_position(items: &[Item]) -> i64 {
    items.last().map_or(GAP, |i| i.position + GAP)
}

/// Puts an item among others in its position's place.
fn insert_by_position(items: &mut Vec<Item>, it: Item) {
    let i = items.partition_point(|x| x.position <= it.position);
    items.insert(i, it);
}

/// Moves an item right after another, or first (`after` none); the list
/// is numbered again when there is no room between the two. Answers the ids
/// of the items whose position changed. Both are on the list.
fn place(items: &mut Vec<Item>, id: &str, after: Option<&str>) -> Vec<String> {
    let Some(from) = items.iter().position(|x| x.id == id) else {
        return Vec::new();
    };
    let mut it = items.remove(from);
    let at = match after {
        None => 0,
        Some(a) => items
            .iter()
            .position(|x| x.id == a)
            .map_or(items.len(), |i| i + 1),
    };
    let prev = at.checked_sub(1).and_then(|i| items.get(i)).map(|x| x.position);
    let next = items.get(at).map(|x| x.position);
    let room = match (prev, next) {
        (None, None) => Some(GAP),
        (Some(p), None) => Some(p + GAP),
        (None, Some(n)) => Some(n - GAP),
        (Some(p), Some(n)) => (n - p >= 2).then(|| p + (n - p) / 2),
    };
    if let Some(pos) = room {
        let moved = it.position != pos;
        it.position = pos;
        items.insert(at, it);
        return if moved { vec![id.to_owned()] } else { Vec::new() };
    }
    items.insert(at, it);
    let mut changed = Vec::new();
    for (i, x) in items.iter_mut().enumerate() {
        let pos = (i as i64 + 1) * GAP;
        if x.position != pos {
            x.position = pos;
            changed.push(x.id.clone());
        }
    }
    changed
}

/// Same text, as people mean it: trimmed, in any case.
fn same_text(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The key a list remembers a text by: the same for the same text in any case.
fn key_of(text: &str) -> String {
    text.trim().to_lowercase()
}

/// An item's text: one line, trimmed, 1 to 200 characters.
fn clean_text(field: &str, s: &str) -> Result<String, ApiError> {
    let one: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let n = one.chars().count();
    if n == 0 || n > MAX_TEXT {
        return Err(ApiError::invalid(field, "a text of 1 to 200 characters"));
    }
    Ok(one)
}

fn parse_due(field: &str, s: &str) -> Result<Due, ApiError> {
    Due::parse(s).ok_or_else(|| {
        ApiError::invalid(
            field,
            "a date such as 2026-11-08 or an instant such as 2026-11-08T17:00:00Z",
        )
    })
}

// ------------------------------------------------------------------ who

pub fn by_person(id: &str) -> By {
    format!("person:{id}").into()
}

fn by_panel(id: &str, name: &str) -> By {
    format!("panel:{id}:{name}").into()
}

/// Who a command's cause names: a person, or a rule, routine or scene.
fn by_cause(c: &Cause) -> Option<By> {
    let id = c.id.as_deref()?;
    let kind = match c.by {
        CauseBy::Person => "person",
        CauseBy::Rule => "rule",
        CauseBy::Routine => "routine",
        CauseBy::Scene => "scene",
        _ => return None,
    };
    Some(format!("{kind}:{id}").into())
}

/// What an event says of who did it: a person's or a wall panel's id.
fn by_event(by: Option<&str>) -> Option<&str> {
    let (kind, rest) = by?.split_once(':')?;
    match kind {
        "person" => Some(rest),
        "panel" => rest.split(':').next(),
        _ => None,
    }
}

/// Whether a text is who as `list_item` keeps it.
pub(crate) fn is_by(by: &str) -> bool {
    let mut p = by.splitn(3, ':');
    let kind = p.next().unwrap_or_default();
    let id = p.next().unwrap_or_default();
    let name = p.next();
    !id.is_empty()
        && by.len() <= 200
        && match kind {
            "panel" => name.is_some(),
            "person" | "rule" | "routine" | "scene" => name.is_none(),
            _ => false,
        }
}

/// Who, with its id as `id` gives it (a home brought in under new ids).
pub(crate) fn by_moved(by: &str, id: impl Fn(&str) -> String) -> String {
    let mut p = by.splitn(3, ':');
    let kind = p.next().unwrap_or_default();
    let old = p.next().unwrap_or_default();
    match p.next() {
        Some(name) => format!("{kind}:{}:{name}", id(old)),
        None => format!("{kind}:{}", id(old)),
    }
}

/// Who did it, as the API answers it: what it is, its id, and its name (a
/// person's, a rule's as it is now; a wall panel's as it was then).
fn who_json(core: &Core, home: &str, by: &str) -> Json {
    let mut p = by.splitn(3, ':');
    let kind = p.next().unwrap_or_default();
    let id = p.next().unwrap_or_default();
    let name = match kind {
        "person" => lock(&core.model).people.get(id).map(|x| x.name.clone()),
        "panel" => p.next().map(str::to_owned),
        _ => crate::automation::name_of(core, home, kind, id),
    };
    let mut v = json!({ "by": kind, "id": id });
    if let Some(n) = name {
        v["name"] = json!(n);
    }
    v
}

/// Who did a change and when it was made.
#[derive(Debug, Clone)]
pub struct Act {
    pub by: Option<By>,
    /// When it was made: now, or earlier for a change sent late.
    pub at: i64,
}

// ------------------------------------------------------------------ the device

fn device_info(mid: &str, name: Option<&str>) -> proto::Device {
    proto::Device::new(
        mid.to_owned(),
        vec![proto::Identifier::new("vendor", format!("list:{mid}"))],
        proto::Availability::Online,
        vec![proto::Part::new(PART, vec![proto::PartCapability::new(CAP)])],
    )
    .maker("homesm")
    .model("List")
    .kind("list")
    .suggested_name(name)
}

fn module_device(core: &Core, list: &str) -> Option<String> {
    lock(&core.model)
        .devices
        .get(list)
        .filter(|d| d.module == MODULE)
        .map(|d| d.module_device.clone())
}

fn home_of(core: &Core, list: &str) -> String {
    lock(&core.model).device_home(list).unwrap_or_default().to_owned()
}

/// Sends a list's counts as its values.
fn publish_counts(core: &Arc<Core>, list: &str, cause: Option<Cause>) {
    let Some(mid) = module_device(core, list) else {
        return;
    };
    let now = now_ms();
    let tz = core.device_time_zone(list);
    let (open, due) = lock(&core.lists).counts(list, now, &tz);
    let reading = |value: &str, n: usize| {
        proto::Reading::new(mid.clone(), PART, CAP, value, Data::Number(n as f64))
            .at(now)
            .cause(cause.clone())
    };
    core.module_readings(MODULE, vec![reading("open", open), reading("due", due)]);
}

fn send_event(core: &Arc<Core>, list: &str, event: &str, text: &str, by: Option<&str>) {
    let Some(mid) = module_device(core, list) else {
        return;
    };
    let mut data = BTreeMap::new();
    data.insert("text".to_owned(), Data::Text(text.to_owned()));
    if let Some(b) = by_event(by) {
        data.insert("by".to_owned(), Data::Text(b.to_owned()));
    }
    core.module_events(MODULE, vec![proto::Event::new(mid, PART, CAP, event).data(data)]);
}

/// Items as the API answers them, each who named.
fn items_json(core: &Core, list: &str, items: &[Item]) -> Vec<Json> {
    let home = home_of(core, list);
    let who = |b: &str| who_json(core, &home, b);
    items.iter().map(|i| i.json(&who)).collect()
}

/// Tells screens showing the list: changed items, or `{id, removed}`.
fn send_items(core: &Core, list: &str, items: Vec<Json>) {
    if !items.is_empty() {
        let items = Json::Array(items);
        core.bus.send(
            Topic::Lists {
                home: home_of(core, list),
                device: Some(list.to_owned()),
            },
            items.clone(),
        );
        core.bus.send(
            Topic::List {
                device: list.to_owned(),
            },
            items,
        );
    }
}

/// Tells the overview of every list of a home that a list's kind or
/// default changed.
fn send_lists(core: &Core, home: &str) {
    core.bus.send(
        Topic::Lists {
            home: home.to_owned(),
            device: None,
        },
        Json::Null,
    );
}

fn send_removed(core: &Core, list: &str, gone: &[Item]) {
    send_items(
        core,
        list,
        gone.iter()
            .map(|i| json!({ "id": i.id, "removed": true }))
            .collect(),
    );
}

/// The home's default list of a kind: the one chosen, else the first added
/// of that kind.
pub fn default_list(core: &Core, home: &str, kind: Kind) -> Option<String> {
    let mut lists: Vec<(i64, String)> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE && d.home == home)
        .map(|d| (d.added, d.id.clone()))
        .collect();
    lists.sort();
    let l = lock(&core.lists);
    let of_kind: Vec<(&String, bool)> = lists
        .iter()
        .filter_map(|(_, id)| {
            let s = l.settings.get(id)?;
            (s.kind == kind).then_some((id, s.chosen))
        })
        .collect();
    of_kind
        .iter()
        .find(|(_, chosen)| *chosen)
        .or(of_kind.first())
        .map(|(id, _)| (*id).clone())
}

/// A list with its kind and counts, without its items.
pub fn list_json(core: &Core, list: &str) -> Option<Json> {
    json_of(core, list, None)
}

/// A list with its kind and counts, its items, sections and parts of More
/// options, its stars and claims as `reader` may see them.
pub fn list_with_items(core: &Core, list: &str, reader: more::Reader<'_>) -> Option<Json> {
    json_of(core, list, Some(reader))
}

/// A list's JSON, with its items for a reader when one is given.
fn json_of(core: &Core, list: &str, items_for: Option<more::Reader<'_>>) -> Option<Json> {
    let with_items = items_for.is_some();
    let (name, place, home, hidden) = {
        let m = lock(&core.model);
        let d = m.devices.get(list).filter(|d| d.module == MODULE)?;
        (d.name.clone(), d.place.clone(), d.home.clone(), d.hidden)
    };
    let tz = core.device_time_zone(list);
    let (open, due, kind, items) = {
        let l = lock(&core.lists);
        let (open, due) = l.counts(list, now_ms(), &tz);
        let kind = l
            .settings
            .get(list)
            .map_or_else(|| Kind::by_name(&name), |s| s.kind);
        let items = with_items.then(|| l.items.get(list).cloned().unwrap_or_default());
        (open, due, kind, items)
    };
    let default = default_list(core, &home, kind).as_deref() == Some(list);
    let mut v = json!({
        "id": list, "name": name, "kind": kind.as_str(), "default": default, "open": open, "due": due,
    });
    if let Some(p) = place {
        v["place"] = json!(p);
    }
    // A hidden list says so, so that pages leave it out where a list is picked.
    if hidden {
        v["hidden"] = json!(true);
    }
    shop::add_json(core, list, &mut v, with_items);
    if let Some(r) = items_for {
        more::add_json(core, list, &mut v, r);
    }
    if let Some(items) = items {
        v["items"] = Json::Array(items_json(core, list, &items));
    }
    Some(v)
}

// ------------------------------------------------------------------ storage

fn sql(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Writes items as they are now. An item's note and steps are not held in
/// memory, so a row keeps those it has (`todo::write_note` and
/// `more::write_steps` change them).
fn write_items(conn: &Connection, list: &str, items: &[Item]) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(sql)?;
    for it in items {
        tx.execute(
            "INSERT INTO list_item (id, list, text, done, due, added, done_at, added_by, done_by, position, changed, more)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET text = ?3, done = ?4, due = ?5, added = ?6, done_at = ?7,
                added_by = ?8, done_by = ?9, position = ?10, changed = ?11,
                more = nullif(json_patch(
                    json_patch('{}', json_object('note', json_extract(list_item.more, '$.note'),
                        'steps', json(json_extract(list_item.more, '$.steps')))),
                    coalesce(?12, '{}')), '{}')",
            params![
                it.id,
                list,
                it.text,
                it.done as i64,
                it.due.map(|d| d.text()),
                it.added,
                it.done_at,
                it.added_by.as_deref(),
                it.done_by.as_deref(),
                it.position,
                it.changed,
                it.more.text()
            ],
        )
        .map_err(sql)?;
    }
    tx.commit().map_err(sql)
}

fn remembered_row(conn: &Connection, list: &str, key: &str) -> rusqlite::Result<Option<Remembered>> {
    conn.query_row(
        "SELECT text, section, quantity, uses, last FROM list_remembered WHERE list = ?1 AND key = ?2",
        params![list, key],
        |r| {
            Ok(Remembered {
                text: r.get(0)?,
                section: r.get(1)?,
                quantity: r.get(2)?,
                uses: r.get(3)?,
                last: r.get(4)?,
            })
        },
    )
    .optional()
}

/// Keeps a home's remembered rows within [`MAX_REMEMBERED`], the least
/// recently used going first.
fn trim_remembered(conn: &Connection, home: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM list_remembered WHERE rowid IN (
            SELECT r.rowid FROM list_remembered r JOIN device d ON d.id = r.list
            WHERE d.home = ?1 ORDER BY r.last DESC, r.uses DESC LIMIT -1 OFFSET ?2)",
        params![home, MAX_REMEMBERED as i64],
    )
}

/// Deletes items, folding those ticked off into what the list remembers.
/// Answers the remembered rows as they were before.
fn fold_rows(
    conn: &Connection,
    home: &str,
    list: &str,
    gone: &[Item],
) -> Result<Vec<(String, Option<Remembered>)>, String> {
    let tx = conn.unchecked_transaction().map_err(sql)?;
    let mut before: Vec<(String, Option<Remembered>)> = Vec::new();
    for it in gone {
        if it.done {
            let key = key_of(&it.text);
            if !before.iter().any(|(k, _)| *k == key) {
                before.push((key.clone(), remembered_row(&tx, list, &key).map_err(sql)?));
            }
            // The section and quantity it had last, as the household chose them.
            let (section, quantity) = shop::remembered_fields(&it.more);
            tx.execute(
                "INSERT INTO list_remembered (list, key, text, section, quantity, uses, last)
                 VALUES (?1, ?2, ?3, ?5, ?6, 1, ?4)
                 ON CONFLICT(list, key) DO UPDATE SET text = excluded.text,
                    section = excluded.section, quantity = excluded.quantity,
                    uses = uses + 1, last = max(last, excluded.last)",
                params![
                    list,
                    key,
                    it.text,
                    it.done_at.unwrap_or(it.changed),
                    section,
                    quantity
                ],
            )
            .map_err(sql)?;
        }
        tx.execute("DELETE FROM list_item WHERE id = ?1", params![it.id])
            .map_err(sql)?;
    }
    if !before.is_empty() {
        trim_remembered(&tx, home).map_err(sql)?;
    }
    tx.commit().map_err(sql)?;
    Ok(before)
}

/// Writes items back and the remembered rows as they were.
fn restore_rows(
    conn: &Connection,
    list: &str,
    items: &[Item],
    remembered: &[(String, Option<Remembered>)],
) -> Result<(), String> {
    write_items(conn, list, items)?;
    let tx = conn.unchecked_transaction().map_err(sql)?;
    for (key, r) in remembered {
        match r {
            None => {
                tx.execute(
                    "DELETE FROM list_remembered WHERE list = ?1 AND key = ?2",
                    params![list, key],
                )
                .map_err(sql)?;
            }
            Some(r) => {
                tx.execute(
                    "INSERT OR REPLACE INTO list_remembered (list, key, text, section, quantity, uses, last)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![list, key, r.text, r.section, r.quantity, r.uses, r.last],
                )
                .map_err(sql)?;
            }
        }
    }
    tx.commit().map_err(sql)
}

fn write_settings(conn: &Connection, rows: &[(String, Settings)]) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(sql)?;
    for (list, s) in rows {
        tx.execute(
            "INSERT INTO list (device, kind, is_default) VALUES (?1, ?2, ?3)
             ON CONFLICT(device) DO UPDATE SET kind = ?2, is_default = ?3",
            params![list, s.kind.as_str(), s.chosen as i64],
        )
        .map_err(sql)?;
    }
    tx.commit().map_err(sql)
}

// ------------------------------------------------------------------ starting

/// The lists without settings, with the kind their name gives them.
fn kinds_by_name(lists: &[(String, String)], have: &HashMap<String, Settings>) -> Vec<(String, Settings)> {
    lists
        .iter()
        .filter(|(id, _)| !have.contains_key(id))
        .map(|(id, name)| {
            (
                id.clone(),
                Settings {
                    kind: Kind::by_name(name),
                    chosen: false,
                },
            )
        })
        .collect()
}

/// Reads every list's settings and items, gives a list kept from before
/// kinds its kind by its name, gives every list its values and starts the
/// task that says when items fall due and folds away what is done.
pub async fn start(core: &Arc<Core>) {
    type Rows = (Vec<(String, Item)>, Vec<(String, Settings)>);
    let read: Result<Rows, String> = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT list, id, text, done, due, added, done_at, added_by, done_by, position, changed, more
                     FROM list_item ORDER BY list, position, added, id",
                )
                .map_err(sql)?;
            let items = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        Item {
                            id: r.get(1)?,
                            text: r.get(2)?,
                            done: r.get::<_, i64>(3)? != 0,
                            due: r.get::<_, Option<String>>(4)?.as_deref().and_then(Due::parse),
                            added: r.get(5)?,
                            done_at: r.get(6)?,
                            added_by: r.get::<_, Option<String>>(7)?.map(Into::into),
                            done_by: r.get::<_, Option<String>>(8)?.map(Into::into),
                            position: r.get(9)?,
                            changed: r.get(10)?,
                            more: More::read(r.get::<_, Option<String>>(11)?.as_deref()),
                        },
                    ))
                })
                .map_err(sql)?
                .flatten()
                .collect();
            let mut st = dbs
                .home
                .prepare("SELECT device, kind, is_default FROM list")
                .map_err(sql)?;
            let settings = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .map_err(sql)?
                .flatten()
                .map(|(d, k, c)| {
                    (
                        d,
                        Settings {
                            kind: Kind::parse(&k).unwrap_or(Kind::Todo),
                            chosen: c != 0,
                        },
                    )
                })
                .collect();
            Ok((items, settings))
        })
        .await;
    let (rows, settings) = read.unwrap_or_else(|e| {
        tracing::warn!("reading the lists: {e}");
        (Vec::new(), Vec::new())
    });
    let lists: Vec<(String, String)> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .map(|d| (d.id.clone(), d.name.clone()))
        .collect();
    let (orphans, missing) = {
        let mut l = lock(&core.lists);
        let mut orphans = 0;
        for (id, _) in &lists {
            l.items.insert(id.clone(), Vec::new());
        }
        for (list, s) in settings {
            if l.items.contains_key(&list) {
                l.settings.insert(list, s);
            } else {
                orphans += 1;
            }
        }
        for (list, it) in rows {
            let Some(items) = l.items.get_mut(&list) else {
                orphans += 1;
                continue;
            };
            items.push(it);
        }
        let missing = kinds_by_name(&lists, &l.settings);
        for (id, s) in &missing {
            l.settings.insert(id.clone(), *s);
        }
        // Items fall due from now on; those that fell due while the core was
        // stopped do not send their event later.
        l.checked_until = now_ms();
        (orphans, missing)
    };
    if !missing.is_empty() {
        let n = missing.len();
        if let Err(e) = core.db.call(move |dbs| write_settings(&dbs.home, &missing)).await {
            tracing::warn!("giving the lists their kinds: {e}");
        } else {
            tracing::info!("{n} lists got their kind by their name");
        }
    }
    shop::start(core).await;
    more::start(core).await;
    if orphans > 0 {
        core.db.post(|dbs| {
            for t in [
                "DELETE FROM list_item WHERE list NOT IN (SELECT id FROM device)",
                "DELETE FROM list WHERE device NOT IN (SELECT id FROM device)",
                "DELETE FROM list_remembered WHERE list NOT IN (SELECT id FROM device)",
            ] {
                let _ = dbs.home.execute(t, []);
            }
        });
    }
    for (id, _) in &lists {
        publish_counts(core, id, None);
    }
    let core2 = core.clone();
    tokio::spawn(async move { run(core2).await });
}

fn sooner(next: &mut Option<i64>, at: i64) {
    *next = Some(next.map_or(at, |n| n.min(at)));
}

/// Sleeps until the next item falls due, the next item ticked off folds
/// away or the next undo ends, and does it; woken when items change.
async fn run(core: Arc<Core>) {
    loop {
        let now = now_ms();
        // Each list's dates are in its home's time zone.
        let lists: Vec<String> = lock(&core.lists).items.keys().cloned().collect();
        let (zones, installation): (HashMap<String, TimeZone>, TimeZone) = {
            let m = lock(&core.model);
            (
                lists
                    .iter()
                    .map(|l| (l.clone(), m.device_tz(l).clone()))
                    .collect(),
                m.meta.tz.clone(),
            )
        };
        let (fired, fold, remind, next) = {
            let mut l = lock(&core.lists);
            let from = l.checked_until;
            let fold_from = l.fold_from;
            let mut fired: Vec<(String, String)> = Vec::new();
            let mut remind: Vec<(String, Item)> = Vec::new();
            let mut fold: Vec<String> = Vec::new();
            let mut next: Option<i64> = None;
            for (list, items) in &l.items {
                let tz = zones.get(list).unwrap_or(&installation);
                for it in items {
                    if it.done {
                        let Some(at) = it.done_at.map(|t| t + FOLD_AFTER) else {
                            continue;
                        };
                        if at > now {
                            sooner(&mut next, at);
                        } else if now < fold_from {
                            sooner(&mut next, fold_from);
                        } else if fold.last() != Some(list) {
                            fold.push(list.clone());
                        }
                        continue;
                    }
                    // Its reminder: at its time, or in the morning of its day.
                    if let Some(r) = it.due.map(|d| todo::remind_at(d, tz)) {
                        if r > from && r > it.added && r <= now {
                            remind.push((list.clone(), it.clone()));
                        } else if r > now {
                            sooner(&mut next, r);
                        }
                    }
                    let Some(at) = it.due.map(|d| d.moment(tz)) else {
                        continue;
                    };
                    // An item added when it was due already does not fall due.
                    if at > from && at > it.added && at <= now {
                        fired.push((list.clone(), it.text.clone()));
                    } else if at > now {
                        sooner(&mut next, at);
                    }
                }
            }
            l.undos.retain(|u| u.until > now);
            if let Some(u) = l.undos.front() {
                sooner(&mut next, u.until);
            }
            if let Some(at) = shop::next_trip_end(&l, now) {
                sooner(&mut next, at);
            }
            l.checked_until = l.checked_until.max(now);
            (fired, fold, remind, next)
        };
        shop::end_trips_due(&core, now).await;
        let mut touched: Vec<&str> = fired.iter().map(|(l, _)| l.as_str()).collect();
        touched.sort_unstable();
        touched.dedup();
        for list in touched {
            publish_counts(&core, list, None);
        }
        for (list, text) in &fired {
            send_event(&core, list, "item_due", text, None);
        }
        todo::remind(&core, &remind);
        for list in &fold {
            if let Err(e) = take_off(&core, list, Which::Old(now)).await {
                tracing::warn!("folding away what is done on {list}: {}", e.message);
                lock(&core.lists).fold_from = now + FOLD_RETRY;
            }
        }
        // Turns passed by the calendar, photos of items gone (lists/more.rs).
        let next = match more::tend(&core, now).await {
            Some(at) => Some(next.map_or(at, |n: i64| n.min(at))),
            None => next,
        };
        let next = if fold.is_empty() { next } else { Some(now) };
        let sleep = next.map(|n| (n - now_ms()).clamp(50, DAY)).unwrap_or(DAY) as u64;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(sleep)) => {}
            _ = core.lists_wake.notified() => {}
            _ = core.stop.notified() => return,
        }
    }
}

/// A list's device was removed: its items, settings and what it remembers go too.
pub fn forget(core: &Core, id: &str) {
    let had = {
        let mut l = lock(&core.lists);
        l.settings.remove(id);
        l.shop.remove(id);
        l.undos.retain(|u| u.list != id);
        let items = l.items.remove(id);
        // Its parts of More options and its items' photos go.
        l.more.forget(id, items.as_deref().unwrap_or(&[]), now_ms());
        items.is_some()
    };
    if had {
        core.lists_wake.notify_one();
        let id2 = id.to_owned();
        core.db.post(move |dbs| {
            for t in [
                "DELETE FROM list_item WHERE list = ?1",
                "DELETE FROM list WHERE device = ?1",
                "DELETE FROM list_remembered WHERE list = ?1",
            ] {
                let _ = dbs.home.execute(t, params![id2]);
            }
        });
    }
}

// ------------------------------------------------------------------ changing

fn limit(msg: &str) -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg)
}

fn too_many() -> ApiError {
    limit("at most 500 items on a list; remove the ones that are done")
}

/// Adds a list to a home and answers with its device id.
pub async fn add_list(
    core: &Arc<Core>,
    home: &str,
    name: &str,
    place: Option<String>,
    kind: Option<Kind>,
) -> Result<String, ApiError> {
    let count = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .count();
    if count >= MAX_LISTS {
        return Err(limit("at most 50 lists"));
    }
    let mid = format!("l{}", homesm_base::ids::random(8));
    lock(&core.adding).hint(MODULE, &mid, home);
    core.module_devices(MODULE, vec![device_info(&mid, Some(name))], false);
    let id = lock(&core.model)
        .device_id_for(MODULE, &mid)
        .cloned()
        .ok_or_else(|| ApiError::internal("the list was not added"))?;
    let settings = Settings {
        kind: kind.unwrap_or_else(|| Kind::by_name(name)),
        chosen: false,
    };
    {
        let mut l = lock(&core.lists);
        l.items.insert(id.clone(), Vec::new());
        l.settings.insert(id.clone(), settings);
    }
    let row = vec![(id.clone(), settings)];
    core.db.call(move |dbs| write_settings(&dbs.home, &row)).await?;
    if let Some(pl) = place {
        if let Some(d) = lock(&core.model).devices.get_mut(&id) {
            d.place = Some(pl.clone());
        }
        let id2 = id.clone();
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute("UPDATE device SET place = ?1 WHERE id = ?2", params![pl, id2])
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await?;
        core.device_changed(&id);
    }
    let id2 = id.clone();
    core.db
        .call(move |dbs| crate::changes::record(&dbs.home, None, "list.added", &id2, None))
        .await?;
    publish_counts(core, &id, None);
    send_lists(core, home);
    Ok(id)
}

/// Changes a list's kind, or whether it is chosen as its kind's default
/// (choosing it leaves no other of its kind in its home chosen).
async fn set_settings(
    core: &Arc<Core>,
    list: &str,
    kind: Option<Kind>,
    default: Option<bool>,
) -> Result<(), ApiError> {
    let (home, name) = {
        let m = lock(&core.model);
        let d = m.devices.get(list).ok_or_else(|| ApiError::not_found("list"))?;
        (d.home.clone(), d.name.clone())
    };
    let others: Vec<String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE && d.home == home && d.id != list)
        .map(|d| d.id.clone())
        .collect();
    let (rows, before) = {
        let mut l = lock(&core.lists);
        let mut s = l.settings.get(list).copied().unwrap_or(Settings {
            kind: Kind::by_name(&name),
            chosen: false,
        });
        let mut before = vec![(list.to_owned(), l.settings.get(list).copied())];
        if let Some(k) = kind
            && k != s.kind
        {
            s.kind = k;
            s.chosen = false;
        }
        if let Some(d) = default {
            s.chosen = d;
        }
        let mut rows = vec![(list.to_owned(), s)];
        if s.chosen {
            for o in &others {
                if let Some(x) = l.settings.get_mut(o)
                    && x.kind == s.kind
                    && x.chosen
                {
                    before.push((o.clone(), Some(*x)));
                    x.chosen = false;
                    rows.push((o.clone(), *x));
                }
            }
        }
        l.settings.insert(list.to_owned(), s);
        (rows, before)
    };
    if let Err(e) = core.db.call(move |dbs| write_settings(&dbs.home, &rows)).await {
        let mut l = lock(&core.lists);
        for (id, s) in before {
            match s {
                Some(s) => l.settings.insert(id, s),
                None => l.settings.remove(&id),
            };
        }
        return Err(ApiError::internal(e));
    }
    send_lists(core, &home);
    Ok(())
}

/// Writes items, or puts them back in memory as they were when that fails.
async fn save(core: &Core, list: &str, now: Vec<Item>, before: Vec<Item>) -> Result<(), ApiError> {
    let (list2, rows) = (list.to_owned(), now);
    if let Err(e) = core
        .db
        .call(move |dbs| write_items(&dbs.home, &list2, &rows))
        .await
    {
        if let Some(items) = lock(&core.lists).items.get_mut(list) {
            for b in before {
                items.retain(|i| i.id != b.id);
                insert_by_position(items, b);
            }
        }
        return Err(ApiError::internal(e));
    }
    Ok(())
}

/// How an item came on the list when it was added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// A text new to the list.
    New,
    /// Brought back from what the list remembers.
    Remembered,
    /// Ticked off before, to do again.
    Reopened,
    /// On the list already: to do, or ticked off after the add was made.
    There,
}

impl Added {
    /// Whether the item was not on the list before.
    pub fn is_new(self) -> bool {
        matches!(self, Added::New | Added::Remembered)
    }
}

/// What a text matches on a list.
enum Match {
    /// An item that stays as it is.
    There(Item),
    /// An item ticked off, now to do again: as it was, as it is.
    Reopened(Item, Item),
    None,
}

/// Looks for a text on a list and puts an item ticked off back to do, with
/// the shopping fields given.
fn find_text(
    l: &mut Lists,
    list: &str,
    text: &str,
    due: Option<Due>,
    given: &shop::Given,
    act: &Act,
) -> Result<Match, ApiError> {
    let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
    if let Some(it) = items.iter().find(|i| !i.done && same_text(&i.text, text)) {
        return Ok(Match::There(it.clone()));
    }
    let Some(it) = items
        .iter_mut()
        .filter(|i| i.done && same_text(&i.text, text))
        .max_by_key(|i| i.done_at)
    else {
        return Ok(Match::None);
    };
    if it.done_at.is_some_and(|t| t > act.at) {
        return Ok(Match::There(it.clone()));
    }
    let before = it.clone();
    it.done = false;
    it.done_at = None;
    it.done_by = None;
    it.due = due;
    it.added = act.at;
    it.added_by = act.by.clone();
    it.changed = it.changed.max(act.at);
    shop::apply(it, given);
    Ok(Match::Reopened(before, it.clone()))
}

/// Adds an item, unless the list has the text: one to do is answered as it
/// is, one ticked off is put back to do, one the list remembers comes back
/// (with its section and quantity, unless others are given).
pub async fn add_item(
    core: &Arc<Core>,
    list: &str,
    text: &str,
    due: Option<Due>,
    given: shop::Given,
    act: &Act,
    cause: Option<Cause>,
) -> Result<(Item, Added), ApiError> {
    /// What adding comes to, worked out under the lock.
    enum Step {
        There(Item),
        Reopened(Item, Item),
        /// Not on the list: what it remembers is to be read first.
        Look,
        New(Item, Added),
    }
    let text = clean_text("/text", text)?;
    // What the list remembers of the text, once read.
    let mut known: Option<Option<Remembered>> = None;
    loop {
        let step = {
            let mut l = lock(&core.lists);
            shop::check_given(&l, list, &given)?;
            match find_text(&mut l, list, &text, due, &given, act)? {
                Match::There(it) => Step::There(it),
                Match::Reopened(before, it) => Step::Reopened(before, it),
                Match::None => {
                    let more = known
                        .as_ref()
                        .map(|r| shop::new_more(&l, list, &given, r.as_ref()));
                    let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
                    if items.len() >= MAX_ITEMS {
                        return Err(too_many());
                    }
                    match (&known, more) {
                        (None, _) | (_, None) => Step::Look,
                        (Some(r), Some(more)) => {
                            let it = Item {
                                id: homesm_base::ids::new("i_"),
                                text: r.as_ref().map_or_else(|| text.clone(), |r| r.text.clone()),
                                done: false,
                                due,
                                added: act.at,
                                added_by: act.by.clone(),
                                done_at: None,
                                done_by: None,
                                position: last_position(items),
                                changed: act.at,
                                more,
                            };
                            items.push(it.clone());
                            Step::New(
                                it,
                                if r.is_some() {
                                    Added::Remembered
                                } else {
                                    Added::New
                                },
                            )
                        }
                    }
                }
            }
        };
        match step {
            Step::There(it) => return Ok((it, Added::There)),
            Step::Reopened(before, it) => {
                save(core, list, vec![it.clone()], vec![before]).await?;
                return Ok(finish_add(core, list, it, Added::Reopened, cause));
            }
            Step::Look => {
                let (list2, key) = (list.to_owned(), key_of(&text));
                known = Some(
                    core.db
                        .call(move |dbs| remembered_row(&dbs.home, &list2, &key).map_err(sql))
                        .await?,
                );
            }
            Step::New(it, how) => {
                let (list2, row) = (list.to_owned(), it.clone());
                if let Err(e) = core
                    .db
                    .call(move |dbs| write_items(&dbs.home, &list2, &[row]))
                    .await
                {
                    if let Some(items) = lock(&core.lists).items.get_mut(list) {
                        items.retain(|i| i.id != it.id);
                    }
                    return Err(ApiError::internal(e));
                }
                return Ok(finish_add(core, list, it, how, cause));
            }
        }
    }
}

// Tells about an item added or brought back.
fn finish_add(core: &Arc<Core>, list: &str, it: Item, how: Added, cause: Option<Cause>) -> (Item, Added) {
    shop::added(core, list, &it, cause.as_ref());
    send_items(core, list, items_json(core, list, std::slice::from_ref(&it)));
    publish_counts(core, list, cause);
    send_event(core, list, "item_added", &it.text, it.added_by.as_deref());
    core.lists_wake.notify_one();
    (it, how)
}

/// What a change to an item sets: each field given replaces the item's.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemChange {
    pub text: Option<String>,
    pub done: Option<bool>,
    /// Given: a new due date or time, or null to remove it.
    #[serde(default, deserialize_with = "present")]
    pub due: Option<Json>,
    /// Given: the item it moves right after, or null to move it first.
    #[serde(default, deserialize_with = "present")]
    pub after: Option<Json>,
    /// When the change was made; read with `by` into an [`Act`].
    pub at: Option<String>,
    pub by: Option<String>,
    // The shopping fields; each given replaces the item's, null removes it.
    #[serde(default, deserialize_with = "present")]
    pub quantity: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub section: Option<Json>,
    // To-do and chores (lists/todo.rs), `for` on every kind of list;
    // `who`: whose tick it is.
    pub important: Option<bool>,
    #[serde(default, rename = "for", deserialize_with = "present")]
    pub people: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub repeat: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub icon: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub part: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub note: Option<Json>,
    pub who: Option<String>,
    // More options (lists/more.rs): the steps whole, tags, shown from,
    // stars, a rotation and a price; each given replaces the item's.
    #[serde(default, deserialize_with = "present")]
    pub step_list: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub tags: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub show_before: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub stars: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub rotate: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    pub price: Option<Json>,
}

impl ItemChange {
    /// Its to-do fields, to be checked.
    fn todo_raw(&self) -> todo::Raw<'_> {
        todo::Raw {
            important: self.important,
            people: self.people.as_ref(),
            repeat: self.repeat.as_ref(),
            icon: self.icon.as_ref(),
            part: self.part.as_ref(),
            note: self.note.as_ref(),
            who: self.who.as_deref(),
        }
    }

    /// Its fields of More options, to be checked.
    fn more_raw(&self) -> more::Raw<'_> {
        more::Raw {
            step_list: self.step_list.as_ref(),
            tags: self.tags.as_ref(),
            show_before: self.show_before.as_ref(),
            stars: self.stars.as_ref(),
            rotate: self.rotate.as_ref(),
            price: self.price.as_ref(),
        }
    }
}

fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(d).map(Some)
}

/// Changes an item: its text, its due date or time, done or not, its
/// place. A tick always counts; a text or due date changed before the
/// item's last change is passed over, and so is putting it back to do
/// before it was ticked off. Answers the item, and when the change ticked
/// it off and `undo` asks for one, what undoes that.
pub async fn change_item(
    core: &Arc<Core>,
    list: &str,
    item: &str,
    change: ItemChange,
    act: &Act,
    undo: bool,
    cause: Option<Cause>,
) -> Result<(Item, Option<String>), ApiError> {
    let text = change
        .text
        .as_deref()
        .map(|t| clean_text("/text", t))
        .transpose()?;
    let due = match &change.due {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::String(s)) => Some(Some(parse_due("/due", s)?)),
        Some(_) => return Err(ApiError::invalid("/due", "a date, an instant or null")),
    };
    let after: Option<Option<String>> = match &change.after {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::String(s)) => Some(Some(s.clone())),
        Some(_) => return Err(ApiError::invalid("/after", "an item's id or null")),
    };
    let given = shop::Given::read(&change.quantity, &change.section)?;
    let (l3, l4) = {
        let m = lock(&core.model);
        let home = m.device_home(list).unwrap_or_default();
        (
            todo::Change::read(&m, home, change.todo_raw())?,
            more::Change::read(&m, home, change.more_raw())?,
        )
    };
    let tz = core.device_time_zone(list);
    // The note to write, and whether something was ticked off.
    let mut note: Option<Option<String>> = None;
    let mut ticked = false;
    // The steps to write, and whether something was put back to do.
    let mut steps: Option<Option<String>> = None;
    let mut unticked = false;
    let (before, now, rows, olds) = {
        let mut l = lock(&core.lists);
        shop::check_given(&l, list, &given)?;
        // On a shopping list an item is bought once: no shares.
        let shares = l.settings.get(list).is_none_or(|s| s.kind != Kind::Shopping);
        let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
        let i = items
            .iter()
            .position(|x| x.id == item)
            .ok_or_else(|| ApiError::not_found("item"))?;
        if let Some(Some(a)) = &after
            && (a == item || !items.iter().any(|x| &x.id == a))
        {
            return Err(ApiError::invalid("/after", "another item of the list"));
        }
        let before = items[i].clone();
        let it = &mut items[i];
        let newer = act.at >= it.changed;
        let mut touched = false;
        if let Some(t) = text
            && newer
            && t != it.text
        {
            it.text = t;
            touched = true;
        }
        if let Some(d) = due
            && newer
            && d != it.due
        {
            it.due = d;
            touched = true;
        }
        if newer && shop::apply(it, &given) {
            touched = true;
        }
        // The to-do fields, then the tick: a share, a repeat in place.
        if newer {
            match todo::apply(it, &l3) {
                Ok(t) => touched |= t,
                Err(e) => {
                    *it = before.clone();
                    return Err(e);
                }
            }
            if let Some(n) = &l3.note {
                touched |= it.more.noted != n.is_some();
                it.more.noted = n.is_some();
                note = Some(n.clone());
            }
            // The fields of More options; the steps' texts go to disk.
            steps = more::steps_doc(it, &l4, act.at);
            touched |= more::apply(it, &l4, act.at, &tz);
        }
        match change.done {
            Some(true) => match todo::tick(it, l3.who.as_deref(), act, &tz, shares) {
                Ok(t) => {
                    ticked = t;
                    touched |= t;
                    if t {
                        more::ticked(it, &before, act.at);
                    }
                }
                Err(e) => {
                    *it = before.clone();
                    return Err(e);
                }
            },
            Some(false) => {
                unticked = todo::untick(it, l3.who.as_deref(), act, shares);
                touched |= unticked;
            }
            None => {}
        }
        if touched {
            it.changed = it.changed.max(act.at);
        }
        let mut olds: Vec<Item> = vec![before.clone()];
        let mut ids = vec![item.to_owned()];
        if let Some(a) = &after {
            let positions: HashMap<String, Item> = items.iter().map(|x| (x.id.clone(), x.clone())).collect();
            for id in place(items, item, a.as_deref()) {
                if id != item {
                    olds.extend(positions.get(&id).cloned());
                    ids.push(id);
                }
            }
        }
        let rows: Vec<Item> = ids
            .iter()
            .filter_map(|id| items.iter().find(|x| &x.id == id).cloned())
            .collect();
        let now = rows.first().cloned().unwrap_or_else(|| before.clone());
        (before, now, rows, olds)
    };
    if let Some(n) = note {
        let id = item.to_owned();
        core.db
            .call(move |dbs| todo::write_note(&dbs.home, &id, n.as_deref()).map_err(sql))
            .await?;
    }
    if let Some(s) = steps {
        let id = item.to_owned();
        core.db
            .call(move |dbs| more::write_steps(&dbs.home, &id, s.as_deref()).map_err(sql))
            .await?;
    }
    if rows.len() == 1 && now == before {
        return Ok((now, None));
    }
    save(core, list, rows.clone(), olds).await?;
    send_items(core, list, items_json(core, list, &rows));
    publish_counts(core, list, cause);
    if ticked {
        let by = l3.who.as_deref().map(by_person).or_else(|| act.by.clone());
        send_event(core, list, "item_done", &now.text, by.as_deref());
        shop::ticked(core, list).await;
        // The stars of a chore go to whoever did it.
        more::stars(core, list, more::tick_of(&before, &now).as_deref(), &now, true).await;
    }
    if unticked {
        more::stars(core, list, more::tick_of(&now, &before).as_deref(), &now, false).await;
    }
    let token = (ticked && undo).then(|| lock(&core.lists).keep(list, Undone::Tick(before), now_ms()));
    core.lists_wake.notify_one();
    Ok((now, token))
}

/// Which items to take off a list.
enum Which<'a> {
    One(&'a str),
    /// Every item ticked off.
    Done,
    /// Every item ticked off at least [`FOLD_AFTER`] before this moment.
    Old(i64),
}

/// Takes items off a list, folding those ticked off into what the list
/// remembers. Answers the items, in their order, and the remembered rows as
/// they were.
async fn take_off(
    core: &Arc<Core>,
    list: &str,
    which: Which<'_>,
) -> Result<(Vec<Item>, Vec<(String, Option<Remembered>)>), ApiError> {
    let gone: Vec<Item> = {
        let mut l = lock(&core.lists);
        let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
        let goes = |i: &Item| match which {
            Which::One(id) => i.id == id,
            Which::Done => i.done,
            Which::Old(now) => i.done && i.done_at.is_some_and(|t| t + FOLD_AFTER <= now),
        };
        let gone: Vec<Item> = items.iter().filter(|i| goes(i)).cloned().collect();
        if matches!(which, Which::One(_)) && gone.is_empty() {
            return Err(ApiError::not_found("item"));
        }
        items.retain(|i| !goes(i));
        gone
    };
    if gone.is_empty() {
        return Ok((gone, Vec::new()));
    }
    let home = home_of(core, list);
    let (list2, rows) = (list.to_owned(), gone.clone());
    let before = match core
        .db
        .call(move |dbs| fold_rows(&dbs.home, &home, &list2, &rows))
        .await
    {
        Ok(b) => b,
        Err(e) => {
            if let Some(items) = lock(&core.lists).items.get_mut(list) {
                for it in gone {
                    insert_by_position(items, it);
                }
            }
            return Err(ApiError::internal(e));
        }
    };
    send_removed(core, list, &gone);
    more::left(core, &gone);
    publish_counts(core, list, None);
    core.lists_wake.notify_one();
    Ok((gone, before))
}

/// Removes one item; one ticked off is remembered. Answers what undoes it,
/// when asked for.
pub async fn remove_item(
    core: &Arc<Core>,
    list: &str,
    item: &str,
    act: &Act,
    undo: bool,
) -> Result<Option<String>, ApiError> {
    let (notes, steps) = if undo {
        (
            notes_for(core, list, |i| i.id == item).await,
            steps_for(core, list, |i| i.id == item).await,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let (gone, before) = take_off(core, list, Which::One(item)).await?;
    for it in &gone {
        send_event(core, list, "item_removed", &it.text, act.by.as_deref());
    }
    Ok(undo.then(|| lock(&core.lists).keep(list, Undone::Removed(gone, before, notes, steps), now_ms())))
}

/// The notes of a list's items that `goes` picks, for an undo.
async fn notes_for(core: &Core, list: &str, goes: impl Fn(&Item) -> bool) -> Vec<(String, String)> {
    let ids: Vec<String> = lock(&core.lists)
        .items
        .get(list)
        .map(|v| {
            v.iter()
                .filter(|i| i.more.noted && goes(i))
                .map(|i| i.id.clone())
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Vec::new();
    }
    core.db
        .call(move |dbs| todo::notes_of(&dbs.home, &ids).map_err(sql))
        .await
        .unwrap_or_default()
}

/// The steps of a list's items that `goes` picks, for an undo.
async fn steps_for(core: &Core, list: &str, goes: impl Fn(&Item) -> bool) -> Vec<(String, String)> {
    let ids = more::with_steps(&lock(&core.lists), list, goes);
    if ids.is_empty() {
        return Vec::new();
    }
    core.db
        .call(move |dbs| more::steps_of(&dbs.home, &ids).map_err(sql))
        .await
        .unwrap_or_default()
}

/// Removes every item that is done, folding them into what the list
/// remembers. Answers their ids, and what undoes it when asked for and
/// there were any.
pub async fn clear_done(
    core: &Arc<Core>,
    list: &str,
    undo: bool,
) -> Result<(Vec<String>, Option<String>), ApiError> {
    let (notes, steps) = if undo {
        (
            notes_for(core, list, |i| i.done).await,
            steps_for(core, list, |i| i.done).await,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let (gone, before) = take_off(core, list, Which::Done).await?;
    let ids = gone.iter().map(|i| i.id.clone()).collect();
    let token = (undo && !gone.is_empty())
        .then(|| lock(&core.lists).keep(list, Undone::Removed(gone, before, notes, steps), now_ms()));
    Ok((ids, token))
}

/// Puts back what an undo keeps: the item as it was before its tick, or
/// the items removed in their places with the remembered rows as they were.
async fn undo(core: &Arc<Core>, list: &str, token: &str) -> Result<(), ApiError> {
    let undone = lock(&core.lists)
        .take(list, token, now_ms())
        .ok_or_else(|| ApiError::not_found("undo: it is unknown, or more than 30 s have passed"))?;
    match undone {
        Undone::Tick(was) => {
            let (now, before) = {
                let mut l = lock(&core.lists);
                let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
                let it = items.iter_mut().find(|i| i.id == was.id).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::CONFLICT,
                        "changed_since",
                        "the item is no longer on the list",
                    )
                })?;
                let before = it.clone();
                // Its steps and turn as they were.
                more::untick(it, &was);
                it.done = was.done;
                it.done_at = was.done_at;
                it.done_by = was.done_by;
                it.due = was.due;
                it.changed = was.changed;
                // The shares and a repeat's due date as they were.
                it.more.todo = was.more.todo;
                (it.clone(), before)
            };
            save(core, list, vec![now.clone()], vec![before.clone()]).await?;
            send_items(core, list, items_json(core, list, std::slice::from_ref(&now)));
            // The stars of the tick are taken back.
            more::stars(core, list, more::tick_of(&now, &before).as_deref(), &now, false).await;
        }
        Undone::Removed(items, remembered, notes, steps) => {
            let back: Vec<Item> = {
                let mut l = lock(&core.lists);
                let held = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
                let mut back = Vec::new();
                for it in items {
                    let twice = held
                        .iter()
                        .any(|x| x.id == it.id || (!it.done && !x.done && same_text(&x.text, &it.text)));
                    if !twice && held.len() < MAX_ITEMS {
                        back.push(it.clone());
                        insert_by_position(held, it);
                    }
                }
                back
            };
            let (list2, rows) = (list.to_owned(), back.clone());
            let notes: Vec<(String, String)> = notes
                .into_iter()
                .filter(|(id, _)| back.iter().any(|b| b.id == *id))
                .collect();
            let steps: Vec<(String, String)> = steps
                .into_iter()
                .filter(|(id, _)| back.iter().any(|b| b.id == *id))
                .collect();
            if let Err(e) = core
                .db
                .call(move |dbs| {
                    restore_rows(&dbs.home, &list2, &rows, &remembered)?;
                    more::write_steps_back(&dbs.home, &steps).map_err(sql)?;
                    todo::write_notes(&dbs.home, &notes).map_err(sql)
                })
                .await
            {
                if let Some(held) = lock(&core.lists).items.get_mut(list) {
                    held.retain(|x| !back.iter().any(|b| b.id == x.id));
                }
                return Err(ApiError::internal(e));
            }
            send_items(core, list, items_json(core, list, &back));
        }
    }
    publish_counts(core, list, None);
    core.lists_wake.notify_one();
    Ok(())
}

/// What a list remembers, the most used first.
async fn remembered(core: &Core, list: &str) -> Result<Vec<Remembered>, ApiError> {
    let list = list.to_owned();
    Ok(core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT text, section, quantity, uses, last FROM list_remembered WHERE list = ?1
                     ORDER BY uses DESC, last DESC LIMIT ?2",
                )
                .map_err(sql)?;
            let rows = st
                .query_map(params![list, MAX_REMEMBERED as i64], |r| {
                    Ok(Remembered {
                        text: r.get(0)?,
                        section: r.get(1)?,
                        quantity: r.get(2)?,
                        uses: r.get(3)?,
                        last: r.get(4)?,
                    })
                })
                .map_err(sql)?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await?)
}

// ------------------------------------------------------------------ commands

/// A command to a list, from a person or a rule: done at once.
#[allow(clippy::too_many_arguments)]
pub async fn command(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: BTreeMap<String, Data>,
    cause: Cause,
) -> Result<Json, ApiError> {
    if capability != CAP || !matches!(command, "add" | "mark_done" | "reopen" | "remove" | "clear_done") {
        return Err(ApiError::unsupported(format!(
            "a list has no command {capability}.{command}"
        )));
    }
    let text = || -> Result<String, ApiError> {
        let t = args
            .get("text")
            .and_then(Data::as_str)
            .ok_or_else(|| ApiError::invalid("/args/text", "a text is needed"))?;
        clean_text("/args/text", t)
    };
    let act = Act {
        by: by_cause(&cause),
        at: now_ms(),
    };
    // The item with that text: to do (the oldest), or ticked off (the last).
    let find = |open: bool, text: &str| -> Option<String> {
        let l = lock(&core.lists);
        let items = l.items.get(device)?;
        let same = items
            .iter()
            .filter(|i| i.done != open && same_text(&i.text, text));
        if open {
            same.min_by_key(|i| i.added).map(|i| i.id.clone())
        } else {
            same.max_by_key(|i| i.done_at).map(|i| i.id.clone())
        }
    };
    let evidence: String = match command {
        "add" => {
            let due = match (
                args.get("due").and_then(Data::as_str),
                args.get("due_in").and_then(Data::as_str),
            ) {
                (Some(_), Some(_)) => {
                    return Err(ApiError::invalid("/args/due_in", "give due or due_in, not both"));
                }
                (Some(at), None) => Some(Due::At(parse_rfc3339(at).ok_or_else(|| {
                    ApiError::invalid("/args/due", "an instant such as 2026-11-08T17:00:00Z")
                })?)),
                (None, Some(d)) => Some(Due::At(
                    now_ms()
                        + parse_duration(d)
                            .ok_or_else(|| ApiError::invalid("/args/due_in", "a duration such as PT1H"))?,
                )),
                (None, None) => None,
            };
            let given = shop::Given::of_command(&args)?;
            match add_item(core, device, &text()?, due, given, &act, Some(cause.clone()))
                .await?
                .1
            {
                Added::New => "the item was added",
                Added::Remembered | Added::Reopened => "the item was brought back",
                Added::There => "the item was already on the list to do",
            }
            .into()
        }
        "mark_done" | "reopen" => {
            let open = command == "mark_done";
            match find(open, &text()?) {
                Some(id) => {
                    let change = ItemChange {
                        done: Some(open),
                        ..ItemChange::default()
                    };
                    change_item(core, device, &id, change, &act, false, Some(cause.clone())).await?;
                    if open {
                        "the item was ticked off"
                    } else {
                        "the item was put back to do"
                    }
                    .into()
                }
                None if open => "nothing to tick off: no item to do has this text".into(),
                None => "nothing to put back: no item ticked off has this text".into(),
            }
        }
        "remove" => {
            let t = text()?;
            match find(true, &t).or_else(|| find(false, &t)) {
                Some(id) => {
                    remove_item(core, device, &id, &act, false).await?;
                    "the item was removed".into()
                }
                None => "nothing to remove: no item has this text".into(),
            }
        }
        _ => {
            let (gone, _) = clear_done(core, device, false).await?;
            match gone.len() {
                0 => "nothing was done".into(),
                n => format!("{n} items that were done were removed"),
            }
        }
    };
    let mut op = Op::new("command", cause, who.person.clone());
    op.module = Some(MODULE.into());
    op.device = Some(device.into());
    op.part = Some(part.into());
    op.capability = Some(capability.into());
    op.command = Some(command.into());
    op.args = Some(json!(args));
    op.words = who.words.clone();
    let op_id = op.id.clone();
    lock(&core.ops).insert(op);
    crate::commands::module_operation(
        core,
        MODULE,
        proto::Operation::new(&op_id, proto::OpState::Confirmed).evidence(evidence),
    );
    let json = lock(&core.ops).get(&op_id).map(Op::json).unwrap_or(Json::Null);
    core.bus.send(
        Topic::Operations {
            person: who.person.clone(),
        },
        json.clone(),
    );
    Ok(json)
}

// ------------------------------------------------------------------ the API

type R = Result<Response, ApiError>;

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/lists", get(lists_get).post(list_add))
        .route("/lists/today", get(today_get))
        .route("/lists/{id}", get(list_get).patch(list_patch))
        .route("/lists/{id}/items", post(item_add))
        .route(
            "/lists/{id}/items/{item}",
            get(item_get).patch(item_patch).delete(item_delete),
        )
        .route("/lists/{id}/clear", post(clear))
        .route("/lists/{id}/undo", post(undo_post))
        .route("/lists/{id}/remembered", get(remembered_get))
        .merge(shop::routes())
        // A list written out to a file and brought in from one.
        .merge(out::routes())
        // More options.
        .merge(more::routes())
}

fn answer(status: StatusCode, v: Json) -> R {
    Ok((status, axum::Json(v)).into_response())
}

/// The list exists, the person sees it, and has the right `need` on it.
fn may(core: &Core, p: &Principal, id: &str, need: Right) -> Result<(), ApiError> {
    let m = lock(&core.model);
    if m.devices.get(id).is_none_or(|d| d.module != MODULE) {
        return Err(ApiError::not_found("list"));
    }
    let r = p.device_right(&m, id);
    if r < Right::See {
        return Err(ApiError::not_found("list"));
    }
    if r < need {
        return Err(ApiError::forbidden("you may not change this list"));
    }
    Ok(())
}

/// Who made a change through the API and when: the person, or the wall
/// panel the browser says it is; now, or when a change sent late was made.
async fn act_of(core: &Core, p: &Principal, at: Option<&str>, by: Option<&str>) -> Result<Act, ApiError> {
    let now = now_ms();
    let at = match at {
        None => now,
        Some(s) => parse_rfc3339(s)
            .ok_or_else(|| ApiError::invalid("/at", "an instant such as 2026-11-08T17:00:00Z"))?
            .min(now),
    };
    let by = match by {
        None => by_person(&p.person),
        Some(id) => {
            let x = crate::panels::find(core, p, id)
                .await
                .map_err(|_| ApiError::invalid("/by", "a wall panel of this home"))?;
            by_panel(&x.id, &x.name)
        }
    };
    Ok(Act { by: Some(by), at })
}

async fn lists_get(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let ids: Vec<String> = {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| d.module == MODULE && p.device_right(&m, &d.id) >= Right::See)
            .map(|d| d.id.clone())
            .collect()
    };
    let list: Vec<Json> = ids.iter().filter_map(|id| list_json(&core, id)).collect();
    answer(StatusCode::OK, Json::Array(list))
}

fn kind_of(s: &str) -> Result<Kind, ApiError> {
    Kind::parse(s).ok_or_else(|| ApiError::invalid("/kind", "shopping, todo or chores"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListNew {
    name: String,
    place: Option<String>,
    kind: Option<String>,
}

async fn list_add(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<ListNew>) -> R {
    let name = b.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(ApiError::invalid("/name", "a name of 1 to 60 characters"));
    }
    let kind = b.kind.as_deref().map(kind_of).transpose()?;
    crate::building::room(&lock(&core.model), &p.home)?;
    {
        let m = lock(&core.model);
        if let Some(pl) = &b.place
            && !p.has_place(&m, pl)
        {
            return Err(ApiError::invalid("/place", "no such place"));
        }
        let in_place = b
            .place
            .as_ref()
            .is_some_and(|pl| p.place_right(&m, pl) >= Right::Configure);
        if !p.is_admin() && p.rights.home < Right::Configure && !in_place {
            return Err(ApiError::forbidden("you may not add lists"));
        }
    }
    let id = add_list(&core, &p.home, &name, b.place, kind).await?;
    let j = list_with_items(&core, &id, more::Reader::Person(&p))
        .ok_or_else(|| ApiError::internal("the list vanished"))?;
    answer(StatusCode::CREATED, j)
}

async fn list_get(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may(&core, &p, &id, Right::See)?;
    answer(
        StatusCode::OK,
        list_with_items(&core, &id, more::Reader::Person(&p)).ok_or_else(|| ApiError::not_found("list"))?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListChange {
    kind: Option<String>,
    default: Option<bool>,
}

async fn list_patch(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ListChange>,
) -> R {
    may(&core, &p, &id, Right::Configure)?;
    let kind = b.kind.as_deref().map(kind_of).transpose()?;
    set_settings(&core, &id, kind, b.default).await?;
    answer(
        StatusCode::OK,
        list_json(&core, &id).ok_or_else(|| ApiError::not_found("list"))?,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemNew {
    text: String,
    due: Option<String>,
    at: Option<String>,
    by: Option<String>,
    // Absent leaves what the list remembers of the text; null is none.
    #[serde(default, deserialize_with = "present")]
    quantity: Option<Json>,
    #[serde(default, deserialize_with = "present")]
    section: Option<Json>,
    // To-do and chores (lists/todo.rs), `for` on every kind of list.
    important: Option<bool>,
    #[serde(default, rename = "for", deserialize_with = "present")]
    people: Option<Json>,
    repeat: Option<Json>,
    icon: Option<Json>,
    part: Option<Json>,
    note: Option<Json>,
    // More options (lists/more.rs).
    tags: Option<Json>,
    show_before: Option<Json>,
    stars: Option<Json>,
    price: Option<Json>,
}

fn one_json(core: &Core, list: &str, it: &Item) -> Json {
    items_json(core, list, std::slice::from_ref(it))
        .pop()
        .unwrap_or(Json::Null)
}

async fn item_add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ItemNew>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let due = b.due.as_deref().map(|d| parse_due("/due", d)).transpose()?;
    // Its to-do fields are checked first and set once it is on the list.
    let more = ItemChange {
        at: b.at.clone(),
        important: b.important,
        people: b.people,
        repeat: b.repeat,
        icon: b.icon,
        part: b.part,
        note: b.note,
        tags: b.tags,
        show_before: b.show_before,
        stars: b.stars,
        price: b.price,
        ..ItemChange::default()
    };
    let l3 = todo::Change::read(&lock(&core.model), &p.home, more.todo_raw())?;
    let l4 = more::Change::read(&lock(&core.model), &p.home, more.more_raw())?;
    if due.is_none()
        && l3
            .repeat
            .as_ref()
            .is_some_and(|r| r.as_ref().is_some_and(|r| !r.after_done))
    {
        return Err(ApiError::invalid(
            "/repeat",
            "a repeat by the calendar needs a due date",
        ));
    }
    let act = act_of(&core, &p, b.at.as_deref(), b.by.as_deref()).await?;
    let given = shop::Given::read(&b.quantity, &b.section)?;
    let (mut item, how) = add_item(&core, &id, &b.text, due, given, &act, Some(p.cause())).await?;
    if (l3.sets() || l4.sets()) && how != Added::There {
        item = change_item(&core, &id, &item.id, more, &act, false, Some(p.cause()))
            .await?
            .0;
    }
    answer(
        if how.is_new() {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        one_json(&core, &id, &item),
    )
}

/// One item, with its note read from disk.
async fn item_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
) -> R {
    may(&core, &p, &id, Right::See)?;
    let it = lock(&core.lists)
        .items
        .get(&id)
        .and_then(|v| v.iter().find(|i| i.id == item).cloned())
        .ok_or_else(|| ApiError::not_found("item"))?;
    let mut v = one_json(&core, &id, &it);
    if it.more.noted {
        let id2 = it.id.clone();
        if let Some(n) = core
            .db
            .call(move |dbs| todo::read_note(&dbs.home, &id2).map_err(sql))
            .await?
        {
            v["note"] = json!(n);
        }
    }
    // Its steps, from disk.
    more::one_json(&core, &it, &mut v).await?;
    answer(StatusCode::OK, v)
}

/// Today and Mine across the lists the person sees.
async fn today_get(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    answer(StatusCode::OK, todo::today_json(&core, &p))
}

async fn item_patch(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
    Body(b): Body<ItemChange>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let act = act_of(&core, &p, b.at.as_deref(), b.by.as_deref()).await?;
    let (it, token) = change_item(&core, &id, &item, b, &act, true, Some(p.cause())).await?;
    let mut v = one_json(&core, &id, &it);
    if let Some(t) = token {
        v["undo"] = json!(t);
    }
    answer(StatusCode::OK, v)
}

async fn item_delete(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, item)): Path<(String, String)>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let act = act_of(&core, &p, None, None).await?;
    let token = remove_item(&core, &id, &item, &act, true).await?;
    let mut v = json!({ "removed": [item] });
    if let Some(t) = token {
        v["undo"] = json!(t);
    }
    answer(StatusCode::OK, v)
}

async fn clear(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may(&core, &p, &id, Right::Control)?;
    let (gone, token) = clear_done(&core, &id, true).await?;
    let mut v = json!({ "removed": gone });
    if let Some(t) = token {
        v["undo"] = json!(t);
    }
    answer(StatusCode::OK, v)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoNew {
    undo: String,
}

async fn undo_post(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<UndoNew>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    undo(&core, &id, &b.undo).await?;
    answer(
        StatusCode::OK,
        list_with_items(&core, &id, more::Reader::Person(&p)).ok_or_else(|| ApiError::not_found("list"))?,
    )
}

async fn remembered_get(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may(&core, &p, &id, Right::See)?;
    let rows: Vec<Json> = remembered(&core, &id)
        .await?
        .iter()
        .map(|r| {
            let mut v = json!({ "text": r.text, "uses": r.uses, "last": format_rfc3339(r.last) });
            shop::remembered_json(r, &mut v);
            v
        })
        .collect();
    answer(StatusCode::OK, Json::Array(rows))
}

pub mod more;
pub mod out;
pub mod shop;
pub mod todo;
pub(crate) mod words;

#[cfg(test)]
mod more_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod todo_tests;
