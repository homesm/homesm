//! The shopping list (architecture.md A55; docs/contracts/api.md, "Lists
//! kept in HomeSM", "A shopping list"): how much of an item, which of the
//! list's sections it is in; a list's sections; and "I'm going shopping".
//! Whom an item is for is the one field of every kind of list
//! (`super::todo`); on a shopping list it is bought once, by anyone.
//!
//! An item's quantity and section are in its `more` document under `shop`,
//! boxed, so that an item without them costs one pointer. A list's
//! sections and its trip are in `list.more`, and in memory only for a list
//! that has them: a list that never changed its sections has the usual ones
//! ([`STANDARD`]), which the UI names in the reader's language. A trip is the
//! shopper, the people they told and when it ends by itself; while it lasts,
//! an item someone else adds is told to the shopper alone. It ends when the
//! shopper says so, when the last item to do is ticked off or [`TRIP_FOR`]
//! after it started, on the lists' one timer.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{post, put};
use homesm_base::time::{HOUR, format_rfc3339, now_ms};
use homesm_base::{Cause, Data};
use homesm_protocol as proto;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::words::{language_of, words};
use super::{
    CAP, Item, Kind, Lists, MODULE, More, PART, R, Remembered, answer, home_of, list_json, may,
    module_device, send_items,
};
use crate::api::{ApiError, Auth, Body};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::Right;

/// Sections on one list.
pub const MAX_SECTIONS: usize = 30;
/// Characters in a section's name.
const MAX_SECTION_NAME: usize = 40;
/// Characters in an item's quantity.
pub const MAX_QUANTITY: usize = 20;
/// People one trip tells.
const MAX_TELL: usize = 50;
/// A trip ends by itself this long after it started.
pub const TRIP_FOR: i64 = 3 * HOUR;
/// The family hears of one list's trip at most once in this long a person.
pub const FAMILY_AGAIN: i64 = HOUR;
/// The family told kept in memory, (list, person, when): within the hour.
pub const MAX_TOLD: usize = 1_000;

/// The usual sections, in the order of a walk through a shop: their ids,
/// icons and colours. The UI names them in the reader's language.
pub const STANDARD: [(&str, &str, &str); 12] = [
    ("produce", "produce", "green"),
    ("bakery", "bread", "amber"),
    ("meat", "meat", "red"),
    ("dairy", "milk", "blue"),
    ("frozen", "snow", "teal"),
    ("pantry", "jar", "orange"),
    ("sweets", "candy", "brown"),
    ("drinks", "bottle", "indigo"),
    ("household", "spray", "violet"),
    ("care", "pump", "slate"),
    ("baby", "baby", "pink"),
    ("pets", "paw", "olive"),
];

/// The icons a section may have.
pub const ICONS: [&str; 20] = [
    "produce", "bread", "meat", "fish", "milk", "egg", "snow", "jar", "candy", "bottle", "coffee", "wine",
    "spray", "pump", "baby", "paw", "flower", "gift", "tag", "cart",
];

/// The colours a section may have: those of the people's avatars.
pub const COLOURS: [&str; 12] = [
    "green", "teal", "blue", "indigo", "violet", "pink", "red", "orange", "amber", "olive", "brown", "slate",
];

// ------------------------------------------------------------------ an item's fields

/// An item's shopping fields, as its `more.shop` keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShopFields {
    /// How much, as typed: "2 kg", "3×".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Box<str>>,
    /// The id of one of the list's sections; none: "Other".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<Box<str>>,
}

impl ShopFields {
    fn is_empty(&self) -> bool {
        self.quantity.is_none() && self.section.is_none()
    }
}

fn fields(more: &More) -> ShopFields {
    more.shop.as_deref().cloned().unwrap_or_default()
}

fn put_fields(more: &mut More, f: ShopFields) {
    more.shop = (!f.is_empty()).then(|| Box::new(f));
}

/// What an add or a change says of the shopping fields: each absent leaves
/// the item's (or, for an item brought back, what the list remembers), none
/// removes it.
#[derive(Debug, Clone, Default)]
pub struct Given {
    pub quantity: Option<Option<String>>,
    pub section: Option<Option<String>>,
}

/// A quantity: one line, trimmed, at most 20 characters; empty is none.
fn clean_quantity(field: &str, s: &str) -> Result<Option<String>, ApiError> {
    let one = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if one.chars().count() > MAX_QUANTITY {
        return Err(ApiError::invalid(field, "a quantity of at most 20 characters"));
    }
    Ok((!one.is_empty()).then_some(one))
}

impl Given {
    /// Reads the fields of a request: `quantity` and `section` a text or
    /// null.
    pub fn read(quantity: &Option<Json>, section: &Option<Json>) -> Result<Given, ApiError> {
        let quantity = match quantity {
            None => None,
            Some(Json::Null) => Some(None),
            Some(Json::String(s)) => Some(clean_quantity("/quantity", s)?),
            Some(_) => return Err(ApiError::invalid("/quantity", "a text or null")),
        };
        let section = match section {
            None => None,
            Some(Json::Null) => Some(None),
            Some(Json::String(s)) => Some(Some(s.clone())),
            Some(_) => return Err(ApiError::invalid("/section", "a section's id or null")),
        };
        Ok(Given { quantity, section })
    }

    /// The quantity a rule's `add` gives.
    pub fn of_command(args: &BTreeMap<String, Data>) -> Result<Given, ApiError> {
        let quantity = match args.get("quantity") {
            None => None,
            Some(d) => {
                let s = d
                    .as_str()
                    .ok_or_else(|| ApiError::invalid("/args/quantity", "a text"))?;
                Some(clean_quantity("/args/quantity", s)?)
            }
        };
        Ok(Given {
            quantity: quantity.filter(Option::is_some),
            ..Given::default()
        })
    }
}

/// A section given is one of the list's.
pub(super) fn check_given(l: &Lists, list: &str, g: &Given) -> Result<(), ApiError> {
    if let Some(Some(s)) = &g.section
        && !has_section(l, list, s)
    {
        return Err(ApiError::invalid("/section", "one of the list's sections"));
    }
    Ok(())
}

fn give(f: &mut ShopFields, g: &Given) {
    if let Some(q) = &g.quantity {
        f.quantity = q.as_deref().map(Into::into);
    }
    if let Some(s) = &g.section {
        f.section = s.as_deref().map(Into::into);
    }
}

/// Sets what is given on an item; answers whether anything changed.
pub(super) fn apply(it: &mut Item, g: &Given) -> bool {
    let mut f = fields(&it.more);
    give(&mut f, g);
    let was = it.more.clone();
    put_fields(&mut it.more, f);
    it.more != was
}

/// A new item's fields: what is given, else the section and the quantity the
/// list remembers of its text (a section the list still has).
pub(super) fn new_more(l: &Lists, list: &str, g: &Given, r: Option<&Remembered>) -> More {
    let mut f = ShopFields::default();
    if let Some(r) = r {
        f.quantity = r.quantity.as_deref().map(Into::into);
        f.section = r
            .section
            .as_deref()
            .filter(|s| has_section(l, list, s))
            .map(Into::into);
    }
    give(&mut f, g);
    let mut more = More::default();
    put_fields(&mut more, f);
    more
}

/// The section and the quantity a list remembers of an item folded away.
pub(super) fn remembered_fields(more: &More) -> (Option<String>, Option<String>) {
    let f = fields(more);
    (f.section.map(Into::into), f.quantity.map(Into::into))
}

/// An item's fields as the API answers them.
pub(super) fn item_json(more: &More, v: &mut Json) {
    let Some(f) = more.shop.as_deref() else {
        return;
    };
    if let Some(q) = &f.quantity {
        v["quantity"] = json!(q);
    }
    if let Some(s) = &f.section {
        v["section"] = json!(s);
    }
}

pub(super) fn remembered_json(r: &Remembered, v: &mut Json) {
    if let Some(s) = &r.section {
        v["section"] = json!(s);
    }
    if let Some(q) = &r.quantity {
        v["quantity"] = json!(q);
    }
}

// ------------------------------------------------------------------ sections

/// A section of a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub id: String,
    /// Its name of its own; none for one of the usual sections, which the UI names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub icon: String,
    pub color: String,
}

/// A shopping trip: someone is at the shops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trip {
    /// The shopper, a person of the home.
    pub by: String,
    pub started: i64,
    /// When it ends by itself.
    pub until: i64,
    /// The people the shopper told.
    #[serde(default)]
    pub tell: Vec<String>,
    /// The store chosen, whose order of the sections the list follows
    /// (lists/more.rs); kept as null when none, so that a change removes it.
    #[serde(default)]
    pub store: Option<String>,
}

/// A list's own sections and its trip, as `list.more` keeps them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListShop {
    /// None: the usual ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<Section>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip: Option<Trip>,
}

impl ListShop {
    fn is_empty(&self) -> bool {
        self.sections.is_none() && self.trip.is_none()
    }
}

/// The usual sections.
pub fn standard() -> Vec<Section> {
    STANDARD
        .iter()
        .map(|(id, icon, color)| Section {
            id: (*id).into(),
            name: None,
            icon: (*icon).into(),
            color: (*color).into(),
        })
        .collect()
}

/// A list's sections, in their order.
pub(super) fn sections_of(l: &Lists, list: &str) -> Vec<Section> {
    l.shop
        .get(list)
        .and_then(|s| s.sections.clone())
        .unwrap_or_else(standard)
}

fn has_section(l: &Lists, list: &str, id: &str) -> bool {
    match l.shop.get(list).and_then(|s| s.sections.as_ref()) {
        Some(own) => own.iter().any(|s| s.id == id),
        None => STANDARD.iter().any(|(s, _, _)| *s == id),
    }
}

/// A section's id: one of the usual ones' or `s_` with up to 30 letters and digits.
fn is_section_id(id: &str) -> bool {
    STANDARD.iter().any(|(s, _, _)| *s == id)
        || id.strip_prefix("s_").is_some_and(|r| {
            (1..=30).contains(&r.len()) && r.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// A section's name: one line, trimmed, 1 to 40 characters.
fn clean_name(field: &str, s: &str) -> Result<String, ApiError> {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = one.chars().count();
    if n == 0 || n > MAX_SECTION_NAME || one.chars().any(char::is_control) {
        return Err(ApiError::invalid(field, "a name of 1 to 40 characters"));
    }
    Ok(one)
}

/// A section as a request gives it; one without an id is new.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SectionNew {
    id: Option<String>,
    name: Option<String>,
    icon: String,
    color: String,
}

/// Checks a list's sections: at most 30, ids of their own, a name for each
/// that is not one of the usual ones, never two of one name (trimmed, in any
/// case), icons and colours of their sets. A new one gets its id.
fn checked(given: Vec<SectionNew>) -> Result<Vec<Section>, ApiError> {
    if given.len() > MAX_SECTIONS {
        return Err(ApiError::invalid("/sections", "at most 30 sections"));
    }
    let mut out: Vec<Section> = Vec::new();
    for (i, s) in given.into_iter().enumerate() {
        let at = |f: &str| format!("/sections/{i}/{f}");
        let id = match s.id {
            Some(id) if is_section_id(&id) => id,
            Some(_) => return Err(ApiError::invalid(at("id"), "a section's id")),
            None => format!("s_{}", homesm_base::ids::random(8)),
        };
        if out.iter().any(|x| x.id == id) {
            return Err(ApiError::invalid(at("id"), "each section once"));
        }
        let name = s
            .name
            .as_deref()
            .map(|n| clean_name(&at("name"), n))
            .transpose()?;
        if name.is_none() && !STANDARD.iter().any(|(x, _, _)| *x == id) {
            return Err(ApiError::invalid(
                at("name"),
                "a name for a section of the list's own",
            ));
        }
        if let Some(n) = &name {
            let key = n.to_lowercase();
            if out
                .iter()
                .any(|x| x.name.as_deref().is_some_and(|m| m.to_lowercase() == key))
            {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "name_taken",
                    format!("the list has a section named {n}"),
                ));
            }
        }
        if !ICONS.contains(&s.icon.as_str()) {
            return Err(ApiError::invalid(at("icon"), "one of the sections' icons"));
        }
        if !COLOURS.contains(&s.color.as_str()) {
            return Err(ApiError::invalid(at("color"), "one of the sections' colours"));
        }
        out.push(Section {
            id,
            name,
            icon: s.icon,
            color: s.color,
        });
    }
    Ok(out)
}

/// Whether a stored `list.more` is one this program reads: an object whose
/// sections, when it has them, pass the checks.
pub(crate) fn stored_ok(more: &Json) -> bool {
    let Some(o) = more.as_object() else {
        return false;
    };
    match o.get("sections") {
        None => true,
        Some(s) => serde_json::from_value::<Vec<SectionNew>>(s.clone())
            .is_ok_and(|x| x.iter().all(|s| s.id.is_some()) && checked(x).is_ok()),
    }
}

/// Writes a part of `list.more` (`sections` or `trip`), keeping the rest;
/// null removes it.
fn write_more(conn: &rusqlite::Connection, list: &str, key: &str, value: &Json) -> Result<(), String> {
    let patch = json!({ key: value }).to_string();
    conn.execute(
        "UPDATE list SET more = nullif(json_patch(coalesce(more, '{}'), ?2), '{}') WHERE device = ?1",
        params![list, patch],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Reads the lists' sections and trips (`list.more`) when the core starts.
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
        tracing::warn!("reading the lists' sections: {e}");
        Vec::new()
    });
    let mut l = lock(&core.lists);
    for (list, more) in rows {
        if !l.items.contains_key(&list) {
            continue;
        }
        let Ok(doc) = serde_json::from_str::<Json>(&more) else {
            continue;
        };
        let mut s: ListShop = serde_json::from_value(doc.clone()).unwrap_or_default();
        if !stored_ok(&doc) {
            s.sections = None;
        }
        if !s.is_empty() {
            l.shop.insert(list.clone(), s);
        }
        // An item in a section the list no longer has is in none.
        let ids: Option<Vec<String>> = l
            .shop
            .get(&list)
            .and_then(|s| s.sections.as_ref())
            .map(|v| v.iter().map(|x| x.id.clone()).collect());
        if let (Some(ids), Some(items)) = (ids, l.items.get_mut(&list)) {
            for it in items.iter_mut() {
                let mut f = fields(&it.more);
                if f.section.as_deref().is_some_and(|s| !ids.iter().any(|x| x == s)) {
                    f.section = None;
                    put_fields(&mut it.more, f);
                }
            }
        }
    }
}

/// Changes a list's sections: the items and remembered rows of a section
/// removed are in none. Answers the items that changed.
async fn set_sections(core: &Arc<Core>, list: &str, new: Vec<Section>) -> Result<(), ApiError> {
    let usual = new == standard();
    let (changed, before_items, before_shop) = {
        let mut l = lock(&core.lists);
        if !l.items.contains_key(list) {
            return Err(ApiError::not_found("list"));
        }
        let before_shop = l.shop.get(list).cloned();
        let entry = l.shop.entry(list.to_owned()).or_default();
        entry.sections = (!usual).then(|| new.clone());
        if entry.is_empty() {
            l.shop.remove(list);
        }
        let items = l.items.get_mut(list).ok_or_else(|| ApiError::not_found("list"))?;
        let mut before_items = Vec::new();
        let mut changed = Vec::new();
        for it in items.iter_mut() {
            let mut f = fields(&it.more);
            if f.section
                .as_deref()
                .is_some_and(|s| !new.iter().any(|x| x.id == s))
            {
                before_items.push(it.clone());
                f.section = None;
                put_fields(&mut it.more, f);
                changed.push(it.clone());
            }
        }
        (changed, before_items, before_shop)
    };
    let (list2, rows) = (list.to_owned(), changed.clone());
    let ids: Vec<String> = new.iter().map(|s| s.id.clone()).collect();
    let value = if usual { Json::Null } else { json!(new) };
    let written = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            write_more(&tx, &list2, "sections", &value)?;
            // Rows remembered in a section that is gone are in none.
            tx.execute(
                "UPDATE list_remembered SET section = NULL
                 WHERE list = ?1 AND section IS NOT NULL AND section NOT IN (SELECT value FROM json_each(?2))",
                params![list2, json!(ids).to_string()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            super::write_items(&dbs.home, &list2, &rows)
        })
        .await;
    if let Err(e) = written {
        let mut l = lock(&core.lists);
        match before_shop {
            Some(s) => l.shop.insert(list.to_owned(), s),
            None => l.shop.remove(list),
        };
        if let Some(items) = l.items.get_mut(list) {
            for b in before_items {
                if let Some(x) = items.iter_mut().find(|x| x.id == b.id) {
                    *x = b;
                }
            }
        }
        return Err(ApiError::internal(e));
    }
    send_items(core, list, super::items_json(core, list, &changed));
    send_head(core, list);
    Ok(())
}

/// A list's sections and trip in its JSON; its sections only with its items.
pub(super) fn add_json(core: &Core, list: &str, v: &mut Json, with_sections: bool) {
    let (sections, trip) = {
        let l = lock(&core.lists);
        (
            with_sections.then(|| sections_of(&l, list)),
            l.shop.get(list).and_then(|s| s.trip.clone()),
        )
    };
    if let Some(s) = sections {
        v["sections"] = json!(s);
    }
    if let Some(t) = trip {
        let home = home_of(core, list);
        v["trip"] = json!({
            "by": super::who_json(core, &home, &format!("person:{}", t.by)),
            "started": format_rfc3339(t.started),
            "until": format_rfc3339(t.until),
            // Whom it told is the shopper's alone (`trip_post`'s answer):
            // ids are made of names, and everyone who sees the list gets this.
            "tell": [],
        });
        if let Some(s) = &t.store {
            v["trip"]["store"] = json!(s);
        }
    }
}

/// Tells screens showing the list its sections and trip as they are now,
/// and its parts of More options: the list without its items. One
/// frame with every person's stars and claims, which `ws.rs` leaves each
/// connection as its person may see them.
pub(super) fn send_head(core: &Core, list: &str) {
    let Some(mut v) = list_json(core, list) else {
        return;
    };
    let sections = sections_of(&lock(&core.lists), list);
    v["sections"] = json!(sections);
    super::more::add_json(core, list, &mut v, super::more::Reader::All);
    core.bus.send(
        Topic::List {
            device: list.to_owned(),
        },
        v,
    );
}

// ------------------------------------------------------------------ a trip to the shops

/// Tells one person, as a notification of the list's home; quietly during
/// quiet hours.
pub(super) fn tell(core: &Arc<Core>, list: &str, person: &str, message: &str, cause: &Cause) {
    tell_with(core, list, person, message, &[], cause);
}

/// [`tell`] with buttons.
fn tell_with(
    core: &Arc<Core>,
    list: &str,
    person: &str,
    message: &str,
    actions: &[homesm_rules::NotifyAction],
    cause: &Cause,
) {
    let home = home_of(core, list);
    let title = lock(&core.model).devices.get(list).map(|d| d.name.clone());
    let now = now_ms();
    let importance = if crate::quiet::silences(core, &home, now) {
        "low"
    } else {
        "normal"
    };
    crate::automation::notify_one(
        core,
        &home,
        person,
        title.as_deref(),
        message,
        importance,
        actions,
        cause,
        now,
    );
}

fn trip_event(core: &Arc<Core>, list: &str, event: &str, by: Option<&str>) {
    let Some(mid) = module_device(core, list) else {
        return;
    };
    let mut data = BTreeMap::new();
    if let Some(b) = by {
        data.insert("by".to_owned(), Data::Text(b.to_owned()));
    }
    core.module_events(MODULE, vec![proto::Event::new(mid, PART, CAP, event).data(data)]);
}

/// The people who may see a list, by id.
fn who_may_see(core: &Core, list: &str) -> Vec<String> {
    let m = lock(&core.model);
    let Some(home) = m.device_home(list).map(str::to_owned) else {
        return Vec::new();
    };
    m.people
        .values()
        .filter(|p| {
            crate::building::rights_in(&m, p, &home)
                .is_some_and(|r| m.right_of(Some(p.id.as_str()), &r, list) >= Right::See)
        })
        .map(|p| p.id.clone())
        .collect()
}

/// Everyone who lives in the list's home and may see it, but the shopper
/// and the home's wall panels: the family an event's "I'm going shopping"
/// tells.
async fn family_of(core: &Arc<Core>, list: &str, shopper: &str, may_see: &[String]) -> Vec<String> {
    let home = home_of(core, list);
    let panels = crate::panels::people_of(core, &home).await;
    let m = lock(&core.model);
    may_see
        .iter()
        .filter(|p| *p != shopper && !panels.contains(*p))
        .filter(|p| {
            crate::presence::info(&m, &home, p).is_some_and(|i| i.role == homesm_rules::Role::Resident)
        })
        .cloned()
        .collect()
}

/// Starts a trip, or tells more people of the shopper's own; tells those
/// newly chosen, and with `family` everyone who lives in the home and sees
/// the list but has heard of its trip within the hour, and sends
/// `trip_started` for a new one.
async fn start_trip(
    core: &Arc<Core>,
    list: &str,
    shopper: &str,
    tell_ids: Vec<String>,
    family: bool,
    store: Option<String>,
) -> Result<(), ApiError> {
    let may_see = who_may_see(core, list);
    let family_ids = if family {
        family_of(core, list, shopper, &may_see).await
    } else {
        Vec::new()
    };
    let chosen: Vec<String> = tell_ids
        .into_iter()
        .filter(|p| p != shopper && may_see.contains(p))
        .collect();
    let now = now_ms();
    let (trip, before, fresh, new_people, fam) = {
        let mut l = lock(&core.lists);
        if l.settings.get(list).is_some_and(|s| s.kind != Kind::Shopping) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "not_shopping",
                "only a shopping list has trips to the shops",
            ));
        }
        super::more::check_store(&l, list, store.as_deref())?;
        let running = l
            .shop
            .get(list)
            .and_then(|s| s.trip.clone())
            .filter(|t| t.until > now);
        if let Some(t) = running.as_ref().filter(|t| t.by != shopper) {
            let who = t.by.clone();
            drop(l);
            let name = lock(&core.model)
                .people
                .get(&who)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "trip_running",
                format!("{name} is shopping already"),
            ));
        }
        let before = l.shop.get(list).cloned();
        // The family not told of this list within the hour.
        l.told.retain(|(_, _, at)| now - at < FAMILY_AGAIN);
        let fam: Vec<String> = family_ids
            .into_iter()
            .filter(|p| !l.told.iter().any(|(li, who, _)| li == list && who == p))
            .collect();
        let chosen: Vec<String> = chosen.into_iter().filter(|p| !fam.contains(p)).collect();
        let (trip, fresh, new_people) = match running {
            Some(mut t) => {
                let new: Vec<String> = chosen.iter().filter(|p| !t.tell.contains(p)).cloned().collect();
                t.tell.extend(new.iter().cloned());
                let told: Vec<String> = fam.iter().filter(|p| !t.tell.contains(p)).cloned().collect();
                t.tell.extend(told);
                if store.is_some() {
                    t.store = store;
                }
                (t, false, new)
            }
            None => (
                Trip {
                    by: shopper.to_owned(),
                    started: now,
                    until: now + TRIP_FOR,
                    tell: chosen.iter().chain(&fam).cloned().collect(),
                    store,
                },
                true,
                chosen,
            ),
        };
        l.shop.entry(list.to_owned()).or_default().trip = Some(trip.clone());
        (trip, before, fresh, new_people, fam)
    };
    let (list2, value) = (list.to_owned(), json!(trip));
    if let Err(e) = core
        .db
        .call(move |dbs| write_more(&dbs.home, &list2, "trip", &value))
        .await
    {
        let mut l = lock(&core.lists);
        match before {
            Some(s) => l.shop.insert(list.to_owned(), s),
            None => l.shop.remove(list),
        };
        return Err(ApiError::internal(e));
    }
    let (name, list_name) = {
        let m = lock(&core.model);
        (
            m.people.get(shopper).map(|p| p.name.clone()).unwrap_or_default(),
            m.devices.get(list).map(|d| d.name.clone()).unwrap_or_default(),
        )
    };
    let cause = Cause::new(homesm_base::CauseBy::Person, shopper);
    for p in &new_people {
        let w = words(&language_of(core, p));
        let message = w.going.replace("{who}", &name).replace("{list}", &list_name);
        tell(core, list, p, &message, &cause);
    }
    if !fam.is_empty() {
        let mut l = lock(&core.lists);
        for p in &fam {
            while l.told.len() >= MAX_TOLD {
                l.told.pop_front();
            }
            l.told.push_back((list.to_owned(), p.clone(), now));
        }
    }
    let link = format!("/lists/{list}");
    for p in &fam {
        let w = words(&language_of(core, p));
        let open = homesm_rules::NotifyAction {
            id: "open".into(),
            label: w.open.into(),
            link: Some(link.clone()),
        };
        let message = w.family.replace("{who}", &name);
        tell_with(core, list, p, &message, std::slice::from_ref(&open), &cause);
    }
    if fresh {
        trip_event(core, list, "trip_started", Some(shopper));
    }
    send_head(core, list);
    core.lists_wake.notify_one();
    Ok(())
}

/// Ends a list's trip, if it has one: `by` who ended it, none when it ended
/// by itself.
async fn end_trip(core: &Arc<Core>, list: &str, by: Option<&str>) {
    let ended = {
        let mut l = lock(&core.lists);
        let had = l.shop.get_mut(list).and_then(|s| s.trip.take()).is_some();
        if l.shop.get(list).is_some_and(ListShop::is_empty) {
            l.shop.remove(list);
        }
        had
    };
    if !ended {
        return;
    }
    let list2 = list.to_owned();
    if let Err(e) = core
        .db
        .call(move |dbs| write_more(&dbs.home, &list2, "trip", &Json::Null))
        .await
    {
        tracing::warn!("ending the trip of {list}: {e}");
    }
    trip_event(core, list, "trip_ended", by);
    send_head(core, list);
}

/// When the next trip ends by itself.
pub(super) fn next_trip_end(l: &Lists, now: i64) -> Option<i64> {
    l.shop
        .values()
        .filter_map(|s| s.trip.as_ref().map(|t| t.until.max(now)))
        .min()
}

/// Ends the trips whose time is up.
pub(super) async fn end_trips_due(core: &Arc<Core>, now: i64) {
    let due: Vec<String> = lock(&core.lists)
        .shop
        .iter()
        .filter(|(_, s)| s.trip.as_ref().is_some_and(|t| t.until <= now))
        .map(|(id, _)| id.clone())
        .collect();
    for list in due {
        end_trip(core, &list, None).await;
    }
}

/// An item was added or brought back: during a trip, the shopper hears of
/// it when someone else added it.
pub(super) fn added(core: &Arc<Core>, list: &str, it: &Item, cause: Option<&Cause>) {
    let Some(shopper) = lock(&core.lists)
        .shop
        .get(list)
        .and_then(|s| s.trip.as_ref())
        .filter(|t| t.until > now_ms())
        .map(|t| t.by.clone())
    else {
        return;
    };
    if it.added_by.as_deref() == Some(format!("person:{shopper}").as_str()) {
        return;
    }
    let w = words(&language_of(core, &shopper));
    let home = home_of(core, list);
    let who = it
        .added_by
        .as_deref()
        .and_then(|b| {
            super::who_json(core, &home, b)["name"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| w.someone.to_owned());
    let item = match fields(&it.more).quantity {
        Some(q) => format!("{}, {q}", it.text),
        None => it.text.clone(),
    };
    let message = w.new.replace("{item}", &item).replace("{who}", &who);
    let cause = cause.cloned().unwrap_or_else(Cause::system);
    tell(core, list, &shopper, &message, &cause);
}

/// An item was ticked off: the last one to do ends the list's trip.
pub(super) async fn ticked(core: &Arc<Core>, list: &str) {
    let ends = {
        let l = lock(&core.lists);
        l.shop.get(list).is_some_and(|s| s.trip.is_some())
            && l.items
                .get(list)
                .is_some_and(|items| items.iter().all(|i| i.done))
    };
    if ends {
        end_trip(core, list, None).await;
    }
}

// ------------------------------------------------------------------ the API

pub(super) fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/lists/{id}/sections", put(sections_put))
        .route("/lists/{id}/trip", post(trip_post).delete(trip_delete))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SectionsChange {
    sections: Vec<SectionNew>,
}

async fn sections_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<SectionsChange>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    let new = checked(b.sections)?;
    set_sections(&core, &id, new).await?;
    let mut v = list_json(&core, &id).ok_or_else(|| ApiError::not_found("list"))?;
    v["sections"] = json!(sections_of(&lock(&core.lists), &id));
    answer(StatusCode::OK, v)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TripNew {
    #[serde(default)]
    tell: Vec<String>,
    /// An event's "I'm going shopping": everyone who lives in the home.
    #[serde(default)]
    family: bool,
    /// The store whose order the list follows (lists/more.rs).
    store: Option<String>,
}

async fn trip_post(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<TripNew>,
) -> R {
    may(&core, &p, &id, Right::Control)?;
    {
        let m = lock(&core.model);
        if b.tell.len() > MAX_TELL || b.tell.iter().any(|x| !m.people.contains_key(x)) {
            return Err(ApiError::invalid("/tell", "at most 50 people of the home"));
        }
    }
    start_trip(&core, &id, &p.person, b.tell, b.family, b.store).await?;
    let mut v = list_json(&core, &id).ok_or_else(|| ApiError::not_found("list"))?;
    let told = lock(&core.lists)
        .shop
        .get(&id)
        .and_then(|s| s.trip.as_ref())
        .map(|t| t.tell.clone())
        .unwrap_or_default();
    if v["trip"].is_object() {
        v["trip"]["tell"] = json!(told);
    }
    answer(StatusCode::OK, v)
}

async fn trip_delete(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may(&core, &p, &id, Right::Control)?;
    end_trip(&core, &id, Some(&p.person)).await;
    answer(
        StatusCode::OK,
        list_json(&core, &id).ok_or_else(|| ApiError::not_found("list"))?,
    )
}

#[cfg(test)]
mod tests;
