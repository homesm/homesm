//! The calendars' API (docs/contracts/api.md, "Calendars"): the stream of
//! time items over every calendar a person may see (`/calendar/items`,
//! `/calendar/days`), the calendars themselves with their owners, levels
//! and state (`/calendars`), the events of calendars kept in HomeSM, the
//! person's own view (`/calendar/view`) and the home's settings
//! (`/calendar/settings`). Every answer is at the asker's level, through
//! the one level function ([`crate::calendar::seen`]), and a calendar the
//! asker sees below `busy` answers as one that does not exist.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::time::{DAY, format_rfc3339, now_ms, parse_rfc3339};
use homesm_ical::kept::{self, Shown, When, Written};
use homesm_words::key;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::edit::{self, Change, Scope, Writer};
use super::store::{self, Row};
use super::{Cal, MODULE};
use crate::api::{ApiError, Auth, Body, Principal};
use crate::calendar::{self as cal, Detail, Item, ItemKind, Level, Occurrence, Surface, Viewer};
use crate::core::{Core, lock};
use crate::model::Right;

type R = Result<Response, ApiError>;

/// Days one `/calendar/items` covers, and items it gives.
pub const MAX_ITEMS_DAYS: i64 = 92;
pub const MAX_ITEMS: usize = 2_000;
/// Days one `/calendar/days` covers, and occurrences it works out.
pub const MAX_DAYS: i64 = 400;
pub const MAX_DAY_OCCURRENCES: usize = 20_000;
/// Occurrences `/calendars/{id}/occurrences` gives.
pub const MAX_OCCURRENCES: usize = 500;
/// Calendars and people one request names.
const MAX_ASKED_CALENDARS: usize = 60;
const MAX_ASKED_PEOPLE: usize = 20;
/// Characters in a calendar's name.
const MAX_NAME: usize = 60;
/// The largest file brought in.
/// The largest file an import brings in: the API's limit for a request's
/// body, which holds it.
const MAX_FILE: usize = crate::MAX_BODY;
/// Bytes of a person's calendar view, and how often its `last` alone is
/// written.
const MAX_VIEW: usize = 16 * 1024;
const VIEW_EVERY: i64 = 60_000;

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/calendars", get(calendars_get).post(calendar_add))
        .route("/calendars/{id}", get(calendar_get).patch(calendar_patch))
        .route("/calendars/{id}/occurrences", get(occurrences_get))
        .route("/calendars/{id}/events", post(event_add))
        .route(
            "/calendars/{id}/events/{event}",
            get(event_get).patch(event_patch).delete(event_delete),
        )
        .route("/calendars/{id}/events/{event}/restore", post(event_restore))
        .route("/calendars/{id}/undo", post(undo_post))
        .route("/calendars/{id}/calendar.ics", get(export))
        .route("/calendars/{id}/import", post(import))
        .route("/calendar/items", get(items_get))
        .route("/calendar/days", get(days_get))
        .route("/calendar/forecast", get(super::forecast::forecast_get))
        .merge(super::places::routes())
        .route("/calendar/view", get(view_get).put(view_put))
        .route("/calendar/linked/{list}", get(super::kids::linked_get))
        .route(
            "/calendar/wish",
            get(super::kids::wish_get).post(super::kids::wish_post),
        )
        .route(
            "/people/{id}/wishes",
            get(super::kids::wishes_get)
                .put(super::kids::wishes_put)
                .delete(super::kids::wishes_delete),
        )
        .route("/calendar/settings", get(settings_get).patch(settings_patch))
}

fn answer(status: StatusCode, v: Json) -> R {
    Ok((status, axum::Json(v)).into_response())
}

/// A calendar answer with its person ids as the asker gets them
/// ([`super::kids::ShownIds`]).
async fn shown(core: &Core, p: &Principal, status: StatusCode, mut v: Json) -> R {
    super::kids::ShownIds::for_asker(core, p).await.apply(&mut v);
    answer(status, v)
}

// ------------------------------------------------------------------ who asks

/// What the asker has of one calendar.
pub(crate) struct Asker {
    pub viewer: Viewer,
    pub right: Right,
    pub level: Level,
    pub cal: Cal,
    /// A child of the home on a calendar that is not their own: they
    /// change none of its events (they send wishes).
    pub child: bool,
}

impl Asker {
    /// Whether the asker may add to the calendar and change what they see
    /// whole.
    pub(crate) fn writes(&self) -> bool {
        self.right >= Right::Control && self.level == Level::Full && !self.cal.sharing.hidden && !self.child
    }
    /// Whether the asker sets its levels and grants: a personal calendar's
    /// owner, those who configure a home calendar.
    pub(crate) fn sets_levels(&self) -> bool {
        match &self.cal.sharing.owner {
            cal::Owner::Person(o) => self.viewer.person.as_deref() == Some(o.as_str()),
            cal::Owner::Home => self.right >= Right::Configure,
        }
    }
}

pub(crate) fn viewer_of(core: &Core, p: &Principal) -> Viewer {
    Viewer::of(&lock(&core.model), &p.home, &p.person)
}

/// The level a person sees a calendar at: its owner's levels, and for a
/// calendar whose owner left `busy` for an administrator, who may keep it.
fn level_of(cal: &Cal, viewer: &Viewer, right: Right) -> Level {
    if cal.sharing.hidden {
        return if right >= Right::See {
            Level::Busy
        } else {
            Level::Hidden
        };
    }
    cal.sharing.level(viewer.person.as_deref(), &viewer.groups)
}

/// The calendar exists for the asker (seen at `busy` or above) and they
/// have the right `need` on it.
pub(crate) fn may(core: &Core, p: &Principal, id: &str, need: Right) -> Result<Asker, ApiError> {
    let (right, viewer, child) = {
        let m = lock(&core.model);
        if m.devices.get(id).is_none_or(|d| !super::core_made(&d.module)) {
            return Err(ApiError::not_found("calendar"));
        }
        (
            p.device_right(&m, id),
            Viewer::of(&m, &p.home, &p.person),
            super::kids::barred(&m, &p.home, &p.person, id),
        )
    };
    let cal = lock(&core.calendars)
        .cals
        .get(id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("calendar"))?;
    let level = level_of(&cal, &viewer, right);
    if right < Right::See || level == Level::Hidden {
        return Err(ApiError::not_found("calendar"));
    }
    if right < need {
        return Err(ApiError::forbidden("you may not change this calendar"));
    }
    // Children change no events but those of a calendar of their own: they
    // tick their chores and send wishes.
    if child && need >= Right::Control {
        return Err(ApiError::forbidden(super::kids::BARRED));
    }
    Ok(Asker {
        viewer,
        right,
        level,
        cal,
        child,
    })
}

/// Every calendar device of the asker's home they see, in the tab's order:
/// the home's first, then each person's (the asker's own first).
pub(crate) fn visible(core: &Core, p: &Principal) -> Vec<String> {
    let ids: Vec<(String, String, Right)> = {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| super::core_made(&d.module) && d.home == p.home)
            .map(|d| (d.id.clone(), d.name.clone(), p.device_right(&m, &d.id)))
            .filter(|(_, _, r)| *r >= Right::See)
            .collect()
    };
    let viewer = viewer_of(core, p);
    let c = lock(&core.calendars);
    let mut list: Vec<(u8, String, String)> = ids
        .into_iter()
        .filter_map(|(id, name, right)| {
            let x = c.cals.get(&id)?;
            if level_of(x, &viewer, right) == Level::Hidden {
                return None;
            }
            let rank = match &x.sharing.owner {
                cal::Owner::Home => 0,
                cal::Owner::Person(o) if *o == p.person => 1,
                cal::Owner::Person(_) => 2,
            };
            Some((rank, name, id))
        })
        .collect();
    list.sort();
    list.into_iter().map(|(_, _, id)| id).collect()
}

// ------------------------------------------------------------------ calendars

fn calendar_json(core: &Core, id: &str, a: &Asker) -> Option<Json> {
    let (name, place, listed) = {
        let m = lock(&core.model);
        let d = m.devices.get(id)?;
        (
            d.name.clone(),
            d.place.clone(),
            d.info.availability != homesm_protocol::Availability::Unknown,
        )
    };
    let x = &a.cal;
    let s = &x.sharing;
    let left = lock(&core.calendars)
        .index
        .get(&x.home)
        .map_or(0, |h| h.left_out(id));
    let mut v = json!({
        "id": id,
        "name": name,
        "events": x.events,
        "soon": x.soon,
        "source": x.source(),
        "owner": s.owner.as_str(),
        "level": a.level.detail().map_or("busy", Detail::as_str),
        "writable": a.writes() && (x.kept() || synced_writes(x)),
    });
    if let Some(p) = place {
        v["place"] = json!(p);
    }
    if !s.people.is_empty() {
        v["people"] = json!(s.people);
    }
    if let Some(c) = &x.colour {
        v["colour"] = json!(c);
    }
    let mut state = "ok";
    let mut left_out = left;
    if let Some(sync) = &x.sync {
        if let Some(t) = sync.synced_at {
            v["synced_at"] = json!(format_rfc3339(t));
        }
        state = match sync.state {
            homesm_protocol::SyncState::Ok => "ok",
            homesm_protocol::SyncState::TooLarge => "too_large",
            homesm_protocol::SyncState::Stale => "stale",
            homesm_protocol::SyncState::SignInAgain => "sign_in_again",
            homesm_protocol::SyncState::Unreachable => "unreachable",
        };
        left_out += sync.left_out.unwrap_or(0);
        let mut acc = json!({
            "provider": sync.account.provider,
            "write": match sync.account.write {
                homesm_protocol::AccountWrite::Granted => "granted",
                homesm_protocol::AccountWrite::NotGranted => "not_granted",
                homesm_protocol::AccountWrite::Password => "password",
                homesm_protocol::AccountWrite::None => "none",
            },
            "own": sync.account.own,
        });
        if let Some(app) = &sync.account.app {
            acc["app"] = json!(app);
        }
        if sync.state == homesm_protocol::SyncState::SignInAgain {
            acc["sign_in_again"] = json!(true);
        }
        v["account"] = acc;
    }
    if left > 0 && state == "ok" {
        state = "too_large";
    }
    // A synced calendar this home and its module do not hold together: the
    // module no longer lists it, or this home has no settings of it (a
    // restore).
    if !x.kept() && (s.hidden || !listed) {
        state = "link_again";
    }
    v["state"] = json!(state);
    if left_out > 0 {
        v["left_out"] = json!(left_out);
    }
    if a.sets_levels() {
        v["levels"] = s.levels.json();
        if s.personal() {
            v["grants"] = s.grants.json();
        }
        v["mark"] = json!(x.mark.as_deref().unwrap_or("none"));
        if s.personal() {
            v["ai"] = json!(s.ai);
            v["speakers"] = json!(s.speakers);
            if x.kept() {
                v["package"] = json!(s.package);
            }
        }
    }
    if x.kept() {
        v["trusted"] = json!(s.trusted);
    } else {
        v["every"] = json!(x.every.unwrap_or(homesm_ical::calendar::EVERY.2));
        if x.sync
            .as_ref()
            .is_some_and(|y| y.account.write == homesm_protocol::AccountWrite::Password)
        {
            v["edit"] = json!(x.edit);
        }
    }
    Some(v)
}

/// Whether HomeSM may write into a synced calendar's account.
fn synced_writes(x: &Cal) -> bool {
    match x.sync.as_ref().map(|s| s.account.write) {
        Some(homesm_protocol::AccountWrite::Granted) | Some(homesm_protocol::AccountWrite::NotGranted) => {
            true
        }
        Some(homesm_protocol::AccountWrite::Password) => x.edit,
        _ => false,
    }
}

/// The asker's language, by the API's one rule (api.md): the request's
/// `Accept-Language` first, then the person's stored language; else the
/// home's, else English.
fn language(core: &Core, p: &Principal, headers: &HeaderMap) -> String {
    crate::api::language(core, p, headers).unwrap_or_else(|| lock(&core.model).home_language())
}

/// The holiday areas a person sees as layers in a home: its areas, the
/// first one first, then the person's own when it is none of them; at most
/// 10, as `GET /calendars` lists them.
fn layer_areas(core: &Core, home: &str, person: Option<&str>) -> Vec<homesm_holidays::Area> {
    let zone = core.home_time_zone(home).name.clone();
    let mut areas = core.holidays.home_areas(home, &zone);
    if let Some(own) = core.holidays.area_of(home, person, &zone)
        && !areas.iter().any(|a| a.id == own.id)
    {
        areas.push(own);
    }
    areas.truncate(10);
    areas
}

/// The holiday layers a person sees in a home, in order: each area's
/// (`holidays:<area>`, as [`layer_areas`] gives them), each followed by its
/// own school layer where it has one (`holidays:<area>:school_holidays`,
/// the school holidays of the person's setting that no school type of it
/// takes), with the area each is named by and whether it is such a school
/// layer.
fn layers_of(core: &Core, home: &str, person: Option<&str>) -> Vec<(String, homesm_holidays::Area, bool)> {
    let zone = core.home_time_zone(home).name.clone();
    let setting = core.holidays.setting_of(home, person, &zone);
    let mut school = crate::holidays::school_layer_ids(core, &setting);
    let mut out = Vec::new();
    for a in layer_areas(core, home, person) {
        let own = format!("{}{}", a.id, crate::holidays::SCHOOL_LAYER);
        out.push((format!("holidays:{}", a.id), a.clone(), false));
        if let Some(i) = school.iter().position(|s| *s == own) {
            school.remove(i);
            out.push((format!("holidays:{own}"), a, true));
        }
    }
    // A school layer whose area is none of the layers' (an area of the
    // person's own setting after its first) comes last.
    for s in school {
        let area = s
            .strip_suffix(crate::holidays::SCHOOL_LAYER)
            .unwrap_or(&s)
            .to_owned();
        out.push((format!("holidays:{s}"), homesm_holidays::Area::new(area), true));
    }
    out
}

/// The ids of the holiday layers a person sees in a home (`holidays:<area>`,
/// and a region's own school layer, `holidays:<area>:school_holidays`).
pub fn layer_ids(core: &Core, home: &str, person: &str) -> Vec<String> {
    layers_of(core, home, Some(person))
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

/// The home's own holiday layers, in the same order: those its rules may
/// name (its areas' and their regions' own school layers, rules.md,
/// "Calendars in rules").
pub fn home_layer_ids(core: &Core, home: &str) -> Vec<String> {
    layers_of(core, home, None)
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

/// An area's name in a language, from the holiday data: a region's own
/// ("Bayern"), a country's for a country ("Deutschland"); its code where the
/// data names it not.
fn area_name(core: &Core, area: &homesm_holidays::Area, lang: &str) -> String {
    let named = |doc: &homesm_holidays::Document, id: &str| {
        doc.area(id)
            .and_then(|a| a.name.as_ref())
            .map(|n| homesm_holidays::name_in(n, lang, &doc.languages))
            .filter(|n| !n.is_empty())
    };
    let public = core.holidays.store.country(area.country());
    if let Some(n) = public.as_deref().and_then(|d| named(d, &area.id)) {
        return n;
    }
    // A school type (DE-MV:bbs) is named by the school holidays,
    // after the region it is in: "… · Vocational Schools".
    if let Some(school) = core.holidays.store.school_doc(area.country())
        && let Some(n) = named(&school, &area.id)
    {
        let above = area.id.rsplit_once(':').map(|(r, _)| r).and_then(|r| {
            public
                .as_deref()
                .and_then(|d| named(d, r))
                .or_else(|| named(&school, r))
        });
        return match above {
            Some(r) => format!("{r} · {n}"),
            None => n,
        };
    }
    area.id.clone()
}

/// An area's name in a language, by its id, as a holiday layer is named
/// elsewhere (CalDAV's display name).
pub(crate) fn area_label(core: &Core, id: &str, lang: &str) -> String {
    area_name(core, &homesm_holidays::Area::new(id), lang)
}

/// The holiday layers of the asker's home and their own, as calendars, each
/// named by its area in the asker's language (a region's own school layer
/// by its region's, with `school`); its events this year are its days and
/// the school holiday periods it holds (the school layer's).
fn layers_json(core: &Core, p: &Principal, lang: &str) -> Vec<Json> {
    let tz = core.home_time_zone(&p.home);
    let year = homesm_base::time::civil_from_days(tz.local_day(now_ms())).0;
    let from = homesm_base::time::days_from_civil(year, 1, 1);
    let to = homesm_base::time::days_from_civil(year + 1, 1, 1) - 1;
    let school = crate::holidays::school_layer(core, &p.home, Some(&p.person), from, to);
    layers_of(core, &p.home, Some(&p.person))
        .into_iter()
        .map(|(id, a, own_school)| {
            let held = id.trim_start_matches("holidays:");
            let days = if own_school {
                0
            } else {
                core.holidays
                    .store
                    .country(a.country())
                    .map_or(0, |doc| homesm_holidays::days_between(&doc, &a, from, to).len())
            };
            let n = days + school.iter().filter(|(area, _, _)| area == held).count();
            let mut v = json!({
                "id": id, "name": area_name(core, &a, lang), "events": n, "soon": 0,
                "source": "holidays", "owner": "home", "level": "full", "writable": false,
                "state": "ok", "area": a.id,
            });
            if own_school {
                v["school"] = json!(true);
            }
            v
        })
        .collect()
}

/// A home's holiday layers before a change of its holiday areas: its own ([`home_layer_ids`], which its rules name) and those each
/// of its people sees ([`layer_ids`]).
pub struct LayersBefore {
    pub home: Vec<String>,
    pub people: Vec<(String, Vec<String>)>,
}

impl LayersBefore {
    /// A home's layers now, its own and those of `people`.
    pub fn of(core: &Core, home: &str, people: Vec<String>) -> LayersBefore {
        LayersBefore {
            home: home_layer_ids(core, home),
            people: people
                .into_iter()
                .map(|p| {
                    let ids = layer_ids(core, home, &p);
                    (p, ids)
                })
                .collect(),
        }
    }
}

/// Where each layer of `old` that is not in `new` went: the one that took
/// its place (the new first area's for the old first, a school type's for
/// its region's own school layer, and so on), or none.
fn moved_layers(old: &[String], new: &[String]) -> HashMap<String, Option<String>> {
    old.iter()
        .enumerate()
        .filter(|(_, o)| !new.contains(o))
        .map(|(i, o)| (o.clone(), new.get(i).filter(|n| !old.contains(n)).cloned()))
        .collect()
}

/// A home's or a person's holiday areas changed, or the holiday data
/// (`before`: the layers before it): a saved set that named a layer that
/// went names the one that took its place, or no longer names it, so that
/// no set loses its holidays without a word and none names a layer the
/// person no longer sees; the home's rules, routines and scenes follow the
/// home's layers the same way (a layer that went with none in its place
/// stays named, and the rule no longer checks until it is changed).
/// Each page then reads the calendars and its view again.
pub async fn layers_moved(core: &Arc<Core>, home: &str, before: LayersBefore) {
    let now_home = home_layer_ids(core, home);
    if before.home != now_home {
        let map: HashMap<String, String> = moved_layers(&before.home, &now_home)
            .into_iter()
            .filter_map(|(o, n)| Some((o, n?)))
            .collect();
        crate::automation::layers_moved(core, home, &map).await;
    }
    let mut moved: Vec<(String, HashMap<String, Option<String>>)> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for (person, old) in before.people {
        let new = layer_ids(core, home, &person);
        if old == new {
            continue;
        }
        let map = moved_layers(&old, &new);
        for x in old.iter().chain(&new) {
            if !ids.contains(x) {
                ids.push(x.clone());
            }
        }
        if !map.is_empty() {
            moved.push((person, map));
        }
    }
    for (person, map) in moved {
        let key = (home.to_owned(), person.clone());
        let held = lock(&core.calendars).views.get(&key).map(|x| x.0.clone());
        let doc = match held {
            Some(d) => Some(d),
            None => {
                let (h, who) = key.clone();
                core.db
                    .call(move |dbs| {
                        Ok(dbs
                            .home
                            .query_row(
                                "SELECT doc FROM calendar_view WHERE home = ?1 AND person = ?2",
                                params![h, who],
                                |r| r.get::<_, String>(0),
                            )
                            .ok())
                    })
                    .await
                    .ok()
                    .flatten()
                    .and_then(|d| serde_json::from_str::<Json>(&d).ok())
            }
        };
        let Some(mut doc) = doc else {
            continue;
        };
        if !rename_layers(&mut doc, &map) {
            continue;
        }
        let now = now_ms();
        let (h, who, text) = (home.to_owned(), person.clone(), doc.to_string());
        let written = core
            .db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "UPDATE calendar_view SET doc = ?3, changed = ?4 WHERE home = ?1 AND person = ?2",
                        params![h, who, text, now],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await;
        if written.is_ok() {
            let mut c = lock(&core.calendars);
            if c.views.contains_key(&key) {
                c.views.insert(key, (doc, now));
            }
        }
    }
    if !ids.is_empty() {
        core.bus.send(
            crate::events::Topic::Calendar {
                home: home.to_owned(),
                calendars: ids.clone(),
            },
            json!({ "calendars": ids, "list": true }),
        );
    }
}

/// Renames or drops the layers a view's sets name, as `map` says, each
/// once in a set; whether anything changed. A set left with none of what it
/// named shows nothing.
fn rename_layers(doc: &mut Json, map: &HashMap<String, Option<String>>) -> bool {
    let mut changed = false;
    let Some(sets) = doc.get_mut("sets").and_then(Json::as_array_mut) else {
        return false;
    };
    for s in sets {
        let named = names_any(s);
        let Some(list) = s.get_mut("calendars").and_then(Json::as_array_mut) else {
            continue;
        };
        let mut out: Vec<Json> = Vec::with_capacity(list.len());
        for c in list.iter() {
            let next = match c.as_str().and_then(|x| map.get(x)) {
                Some(to) => {
                    changed = true;
                    to.clone().map(Json::String)
                }
                None => Some(c.clone()),
            };
            if let Some(n) = next
                && !out.contains(&n)
            {
                out.push(n);
            }
        }
        *list = out;
        if named {
            nothing_left(s);
        }
    }
    changed
}

async fn calendars_get(State(core): State<Arc<Core>>, Auth(p): Auth, headers: HeaderMap) -> R {
    let mut list: Vec<Json> = Vec::new();
    for id in visible(&core, &p) {
        if let Ok(a) = may(&core, &p, &id, Right::See)
            && let Some(j) = calendar_json(&core, &id, &a)
        {
            list.push(j);
        }
    }
    list.extend(layers_json(&core, &p, &language(&core, &p, &headers)));
    list.truncate(60);
    shown(&core, &p, StatusCode::OK, Json::Array(list)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CalendarNew {
    name: String,
    place: Option<String>,
    owner: Option<String>,
    colour: Option<String>,
    people: Option<Vec<String>>,
}

async fn calendar_add(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<CalendarNew>) -> R {
    let name = b.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(ApiError::invalid("/name", "a name of 1 to 60 characters"));
    }
    if let Some(c) = &b.colour
        && !edit::COLOURS.contains(&c.as_str())
    {
        return Err(ApiError::invalid("/colour", "one of the colours people have"));
    }
    let personal = match b.owner.as_deref() {
        None | Some("home") => false,
        Some(o) if o == p.person => true,
        Some(_) => return Err(ApiError::invalid("/owner", "home, or yourself")),
    };
    crate::building::room(&lock(&core.model), &p.home)?;
    let people = {
        let m = lock(&core.model);
        if let Some(pl) = &b.place
            && !p.has_place(&m, pl)
        {
            return Err(ApiError::invalid("/place", "no such place"));
        }
        if personal {
            // A person without a sign-in owns no calendar.
            if m.people.get(&p.person).is_none_or(|x| x.user.is_none()) {
                return Err(ApiError::forbidden("a calendar's owner signs in"));
            }
        } else {
            let in_place = b
                .place
                .as_ref()
                .is_some_and(|pl| p.place_right(&m, pl) >= Right::Configure);
            if !p.is_admin() && p.rights.home < Right::Configure && !in_place {
                return Err(ApiError::forbidden("you may not add calendars"));
            }
        }
        let n = m
            .devices
            .values()
            .filter(|d| d.module == MODULE && d.home == p.home)
            .count();
        if n >= super::MAX_CALENDARS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "at most 20 calendars",
            ));
        }
        let mut people: Vec<String> = Vec::new();
        for (i, x) in b.people.iter().flatten().enumerate() {
            if i >= super::MAX_PEOPLE || !edit::of_home(&m, &p.home, x) {
                return Err(ApiError::invalid(format!("/people/{i}"), "a person of this home"));
            }
            if !people.contains(x) {
                people.push(x.clone());
            }
        }
        people
    };
    let mid = format!("c{}", homesm_base::ids::random(8));
    lock(&core.adding).hint(MODULE, &mid, &p.home);
    core.module_devices(MODULE, vec![super::device_info(&mid, Some(&name))], false);
    let id = lock(&core.model)
        .device_id_for(MODULE, &mid)
        .cloned()
        .ok_or_else(|| ApiError::internal("the calendar was not added"))?;
    let owner = if personal { Some(p.person.clone()) } else { None };
    // A calendar a Host makes for someone else (a child's): the home's Hosts
    // see it whole from the start, everyone else at the home's personal
    // level, until its owner shares more.
    let levels = (personal && !people.is_empty())
        .then(|| {
            let m = lock(&core.model);
            let hosts = m.groups.hosts_id(&crate::groups::scope(&m, &p.home))?;
            let others = lock(&core.calendars)
                .personal_level
                .get(&p.home)
                .copied()
                .unwrap_or(Level::Busy);
            Some(
                cal::Levels {
                    others,
                    people: Vec::new(),
                    groups: vec![(hosts, Level::Full)],
                }
                .json()
                .to_string(),
            )
        })
        .flatten();
    let (id2, colour, people2) = (id.clone(), b.colour.clone(), people.clone());
    let place = b.place.clone();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            if let Some(pl) = &place {
                tx.execute("UPDATE device SET place = ?1 WHERE id = ?2", params![pl, id2])
                    .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO calendar (device, soon, owner, people, colour, levels) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(device) DO UPDATE SET owner = ?3, people = ?4, colour = ?5, levels = ?6",
                params![
                    id2,
                    homesm_ical::calendar::SOON.1,
                    owner,
                    (!people2.is_empty()).then(|| json!(people2).to_string()),
                    colour,
                    levels
                ],
            )
            .map_err(|e| e.to_string())?;
            crate::changes::record(&tx, None, "calendar.added", &id2, None)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    if let Some(pl) = b.place {
        if let Some(d) = lock(&core.model).devices.get_mut(&id) {
            d.place = Some(pl);
        }
        core.device_changed(&id);
    }
    super::adopt(&core, &id).await;
    let a = may(&core, &p, &id, Right::See)?;
    let j = calendar_json(&core, &id, &a).ok_or_else(|| ApiError::internal("the calendar vanished"))?;
    shown(&core, &p, StatusCode::CREATED, j).await
}

async fn calendar_get(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let a = may(&core, &p, &id, Right::See)?;
    let mut j = calendar_json(&core, &id, &a).ok_or_else(|| ApiError::not_found("calendar"))?;
    if a.cal.kept() {
        let id2 = id.clone();
        let mut rows: Vec<Row> = core
            .db
            .call(move |dbs| store::of_calendar(&dbs.home, &id2, None, true))
            .await?;
        rows.sort_by_key(|r| r.event.start.instant(&homesm_base::tz::TimeZone::utc()));
        let tz = core.home_time_zone(&a.cal.home);
        j["items"] = Json::Array(
            rows.iter()
                .filter_map(|r| event_json(r, &a, Surface::App, &tz))
                .collect(),
        );
    }
    shown(&core, &p, StatusCode::OK, j).await
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CalendarChange {
    soon: Option<u32>,
    #[serde(default, deserialize_with = "some_or_null")]
    colour: Option<Option<String>>,
    owner: Option<String>,
    people: Option<Vec<String>>,
    /// `null` puts the default back.
    #[serde(default, deserialize_with = "some_or_null")]
    levels: Option<Option<Json>>,
    grants: Option<Json>,
    mark: Option<String>,
    trusted: Option<bool>,
    edit: Option<bool>,
    /// `null` puts the default back.
    #[serde(default, deserialize_with = "some_or_null")]
    every: Option<Option<u32>>,
    ai: Option<bool>,
    speakers: Option<bool>,
    package: Option<bool>,
}

fn some_or_null<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

async fn calendar_patch(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<CalendarChange>,
) -> R {
    let a = may(&core, &p, &id, Right::See)?;
    let x = &a.cal;
    let s = &x.sharing;
    let configures = a.right >= Right::Configure;
    let owner = s.owned_by(Some(&p.person));
    // Each field for whoever may set it; nothing is saved if one is not.
    let deny = |f: &str| Err(ApiError::forbidden(format!("you may not set {f}")));
    if (b.soon.is_some() || b.colour.is_some() || b.people.is_some()) && !configures {
        return deny("soon, colour or people");
    }
    if (b.levels.is_some() || b.grants.is_some() || b.mark.is_some()) && !a.sets_levels() {
        return deny("levels, grants or the mark");
    }
    if (b.ai.is_some() || b.speakers.is_some() || b.package.is_some()) && !(owner && s.personal()) {
        return deny("what a personal calendar shares");
    }
    if b.trusted.is_some() {
        if !x.kept() {
            return Err(ApiError::invalid("/trusted", "only a calendar kept in HomeSM"));
        }
        if !p.is_admin() {
            return deny("trusted");
        }
    }
    if (b.every.is_some() || b.edit.is_some()) && x.kept() {
        let f = if b.every.is_some() { "/every" } else { "/edit" };
        return Err(ApiError::invalid(f, "only a synced calendar"));
    }
    if (b.every.is_some() || b.edit.is_some()) && !(owner || (!s.personal() && configures)) {
        return deny("every or edit");
    }
    if let Some(o) = &b.owner {
        if o != "home" {
            return Err(ApiError::invalid("/owner", "home"));
        }
        if !p.is_admin() {
            return deny("the owner");
        }
        if x.hidden_since.is_none() {
            return Err(ApiError::invalid(
                "/owner",
                "only a calendar whose owner left the home",
            ));
        }
        // A synced calendar this home does not know keeps its account for
        // the settings it was given for: it is linked again, or removed.
        if !x.kept() {
            return Err(ApiError::invalid("/owner", "only a calendar kept in HomeSM"));
        }
    }
    if let Some(Some(v)) = b.every
        && !(5..=60).contains(&v)
    {
        return Err(ApiError::invalid("/every", "5 to 60 minutes"));
    }
    if let Some(v) = b.soon
        && v > homesm_ical::calendar::SOON.0
    {
        return Err(ApiError::invalid("/soon", "0 to 1440 minutes"));
    }
    if let Some(Some(c)) = &b.colour
        && !edit::COLOURS.contains(&c.as_str())
    {
        return Err(ApiError::invalid("/colour", "one of the colours people have"));
    }
    let levels = match &b.levels {
        Some(Some(v)) => Some(Some(
            cal::Levels::from_json(v).ok_or_else(|| ApiError::invalid("/levels", "CalendarLevels"))?,
        )),
        Some(None) => Some(None),
        None => None,
    };
    let grants = match &b.grants {
        Some(v) => {
            if !s.personal() {
                return Err(ApiError::invalid(
                    "/grants",
                    "a home calendar's are its device's rights",
                ));
            }
            Some(cal::Grants::from_json(v).ok_or_else(|| ApiError::invalid("/grants", "CalendarGrants"))?)
        }
        None => None,
    };
    if let Some(m) = &b.mark
        && !matches!(m.as_str(), "none" | "days_off" | "vacation")
    {
        return Err(ApiError::invalid("/mark", "none, days_off or vacation"));
    }
    let people = match &b.people {
        Some(list) => {
            let m = lock(&core.model);
            let mut out: Vec<String> = Vec::new();
            for (i, x) in list.iter().enumerate() {
                if i >= super::MAX_PEOPLE || !edit::of_home(&m, &x_home(&a), x) {
                    return Err(ApiError::invalid(format!("/people/{i}"), "a person of this home"));
                }
                if !out.contains(x) {
                    out.push(x.clone());
                }
            }
            Some(out)
        }
        None => None,
    };
    let before = super::snap_settings(&core, &id).await;
    let id2 = id.clone();
    let keep_home = b.owner.is_some();
    let shares = json!({
        "ai": b.ai.unwrap_or(s.ai), "speakers": b.speakers.unwrap_or(s.speakers),
        "package": b.package.unwrap_or(s.package),
    })
    .to_string();
    let levels_text = levels.as_ref().map(|l| l.as_ref().map(|l| l.json().to_string()));
    let keep_levels = keep_home.then(|| {
        cal::Levels::all(s.levels.others.max(Level::Busy))
            .json()
            .to_string()
    });
    let grants_text = grants.as_ref().map(|g| g.json().to_string());
    let people_text = people.as_ref().map(|l| json!(l).to_string());
    let (soon, colour, mark, trusted, edit_, every) = (
        b.soon,
        b.colour.clone(),
        b.mark.clone(),
        b.trusted,
        b.edit,
        b.every,
    );
    let by = p.person.clone();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR IGNORE INTO calendar (device, soon) VALUES (?1, ?2)",
                params![id2, homesm_ical::calendar::SOON.1],
            )
            .map_err(|e| e.to_string())?;
            let set = |sql: &str, v: &dyn rusqlite::ToSql| -> Result<(), String> {
                tx.execute(
                    &format!("UPDATE calendar SET {sql} WHERE device = ?1"),
                    params![id2, v],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            };
            if let Some(v) = soon {
                set("soon = ?2", &v)?;
            }
            if let Some(v) = &colour {
                set("colour = ?2", v)?;
            }
            if let Some(v) = &people_text {
                set("people = ?2", v)?;
            }
            if let Some(v) = &levels_text {
                set("levels = ?2", v)?;
            }
            if let Some(v) = &grants_text {
                set("grants = ?2", v)?;
            }
            if let Some(v) = &mark {
                set("mark = ?2", &(v != "none").then_some(v.clone()))?;
            }
            if let Some(v) = trusted {
                set("trusted = ?2", &(v as i64))?;
            }
            if let Some(v) = edit_ {
                set("edit = ?2", &(v as i64))?;
            }
            if let Some(v) = every {
                set("every = ?2", &v)?;
            }
            set("shares = ?2", &shares)?;
            if keep_home {
                // Kept as a home calendar: what its owner gave others, every
                // event's privacy kept.
                set("owner = ?2", &Option::<String>::None)?;
                set("hidden_since = ?2", &Option::<i64>::None)?;
                set("grants = ?2", &Option::<String>::None)?;
                if let Some(l) = &keep_levels {
                    set("levels = ?2", l)?;
                }
            }
            crate::changes::record(&tx, Some(&by), "calendar.changed", &id2, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    super::reload(&core, &id).await;
    if every.is_some() || edit_.is_some() {
        super::synced::configure(&core, &id).await;
    }
    // A calendar that changes owner stops its feed (api.md, "Calendars on
    // other devices").
    if keep_home {
        super::feeds::stop(&core, &id).await;
    }
    let a = may(&core, &p, &id, Right::See)?;
    shown(
        &core,
        &p,
        StatusCode::OK,
        calendar_json(&core, &id, &a).ok_or_else(|| ApiError::not_found("calendar"))?,
    )
    .await
}

fn x_home(a: &Asker) -> String {
    a.cal.home.clone()
}

// ------------------------------------------------------------------ items

/// A whole time item of an event at its start, for [`cal::seen`].
pub(crate) fn row_item(r: &Row, x: &Cal) -> Item {
    let o = Occurrence {
        calendar: r.calendar.clone(),
        occurrence: homesm_protocol::CalendarOccurrence::new(
            r.event.uid.clone(),
            r.event.uid.clone(),
            r.event.start.instant(&homesm_base::tz::TimeZone::utc()),
            r.event.end.instant(&homesm_base::tz::TimeZone::utc()),
        )
        .title(r.event.title.clone())
        .place(r.event.place.clone())
        .tags(r.event.tags.clone())
        .private(r.event.private),
        people: if r.people.is_empty() {
            x.sharing.people.clone()
        } else {
            r.people.clone()
        },
        marks: r.marks.clone(),
        created_by: r.created_by.clone(),
        place_zone: r.place_zone.clone(),
        place_point: r.event.point,
        end_zone: r.event.end_zone.clone(),
    };
    cal::item_of(&o, &x.sharing, x.colour.as_deref(), !x.kept())
}

/// A place's point as the API gives it (`PlacePoint`).
pub(crate) fn point_json(p: kept::Point) -> Json {
    json!({ "latitude": p.latitude(), "longitude": p.longitude() })
}

/// A start or an end as the API gives it: a date (an end the last day)
/// for whole days, else an instant.
fn when_json(w: When, end: bool) -> Json {
    match w {
        When::Day(d) => json!(store::date_text(if end { d - 1 } else { d })),
        When::At(t) => json!(format_rfc3339(t)),
    }
}

/// An event kept in HomeSM at the level the asker sees it; none below
/// `busy`.
pub(crate) fn event_json(
    r: &Row,
    a: &Asker,
    surface: Surface,
    tz: &homesm_base::tz::TimeZone,
) -> Option<Json> {
    let item = row_item(r, &a.cal);
    let seen = cal::seen(&a.viewer, surface, &item)?;
    let d = seen.detail;
    let e = &r.event;
    let mut v = json!({
        "id": e.uid, "calendar": r.calendar, "uid": e.uid,
        "title": if d >= Detail::Titles { e.title.clone() } else { String::new() },
        "starts": when_json(e.start, false), "ends": when_json(e.end, true),
        "all_day": matches!(e.start, When::Day(_)), "detail": d.as_str(),
        "busy": e.busy, "private": e.private, "sequence": e.sequence,
        "created": format_rfc3339(r.created), "changed": format_rfc3339(r.changed),
    });
    let _ = tz;
    if let Some(z) = &e.zone {
        v["zone"] = json!(z);
    }
    if let Some(rr) = &e.repeat {
        v["repeat"] = json!(rr);
        if let Some(s) = &r.repeat_skip {
            v["repeat_skip"] = json!(s);
        }
        if !e.except.is_empty() {
            v["except"] = json!(e.except.iter().map(|w| store::when_text(*w)).collect::<Vec<_>>());
        }
        if !e.overrides.is_empty() {
            v["overrides"] = Json::Array(
                e.overrides
                    .iter()
                    .map(|o| {
                        let mut x = json!({
                            "occurrence": super::occurrence_id(&e.uid, o.of, true),
                            "starts": when_json(o.start, false), "ends": when_json(o.end, true),
                        });
                        if d >= Detail::Titles {
                            if let Some(t) = &o.title {
                                x["title"] = json!(t);
                            }
                            if let Some(pl) = &o.place {
                                x["place"] = json!(pl);
                            }
                            if let Some(s) = &o.status {
                                x["status"] = json!(s);
                            }
                        }
                        if d == Detail::Full
                            && let Some(n) = &o.notes
                        {
                            x["notes"] = json!(n);
                        }
                        x
                    })
                    .collect(),
            );
        }
    }
    if let Some(s) = &e.status {
        v["status"] = json!(s);
    }
    if let Some(c) = r.colour.as_ref().or(a.cal.colour.as_ref()) {
        v["colour"] = json!(c);
    }
    if e.meeting() {
        v["meeting"] = json!(true);
    }
    marks_json(&mut v, &seen.marks);
    if d >= Detail::Titles {
        if let Some(pl) = &e.place {
            v["place"] = json!(pl);
        }
        if let Some(z) = &r.place_zone {
            v["place_zone"] = json!(z);
        }
        if let Some(pt) = e.point.filter(|_| e.place.is_some()) {
            v["place_point"] = point_json(pt);
        }
        if let Some(z) = &e.end_zone {
            v["end_zone"] = json!(z);
        }
    }
    if d == Detail::Full {
        if let Some(n) = &e.notes {
            v["notes"] = json!(n);
        }
        if !r.people.is_empty() {
            v["people"] = json!(r.people);
        }
        if !e.tags.is_empty() {
            v["tags"] = json!(e.tags);
        }
        if !e.reminders.is_empty() {
            v["reminders"] = json!(e.reminders);
        }
        if let Some(c) = &r.created_by {
            v["created_by"] = json!(c);
        }
        if let Some(o) = r.origin.as_ref().and_then(store::origin_json) {
            v["origin"] = o;
        }
        if !r.copies.is_empty() {
            v["also_in"] = json!(r.copies);
        }
    }
    v["can"] = json!(if d == Detail::Full && a.writes() {
        vec!["edit", "move", "remove"]
    } else {
        Vec::new()
    });
    Some(v)
}

/// An event's icon, star and the lists it links, as [`cal::seen`] left
/// them for the asker: nothing below `titles`, only the lists they see.
pub(crate) fn marks_json(v: &mut Json, m: &cal::Marks) {
    if let Some(i) = &m.icon {
        v["icon"] = json!(i);
    }
    if m.star {
        v["star"] = json!(true);
    }
    if !m.lists.is_empty() {
        v["lists"] = json!(m.lists);
    }
}

/// Names a `list_readers` entry holds at most.
const MAX_READER_NAMES: usize = 20;

/// Who sees each of an event's linked lists besides the asker, for its
/// sheet's "Only you" (`list_readers`, api.md): of the people of the home
/// who see the whole `item` at `titles` or above (where its links show),
/// those who may also see the list, for each of `lists` (those the asker
/// sees) that fewer of them see than the event. Their names only for an
/// asker who learns a calendar's people (`kids::learns_names`: one who lives
/// in the home, or a wall panel, `panel`); anyone else learns how many.
pub(crate) fn list_readers(
    m: &crate::model::Model,
    p: &Principal,
    panel: bool,
    item: &Item,
    lists: &[String],
) -> Option<Json> {
    if lists.is_empty() {
        return None;
    }
    let (home, asker) = (p.home.as_str(), p.person.as_str());
    // Those who see the event's links, with the lists each may see.
    let mut sees: Vec<(&str, &str, Vec<String>)> = Vec::new();
    for (id, person) in &m.people {
        if !edit::of_home(m, home, id) {
            continue;
        }
        let Some(rights) =
            crate::building::rights_in(m, person, home).map(|r| crate::building::narrowed_to(m, &r, home))
        else {
            continue;
        };
        if m.right_of(Some(id), &rights, &item.calendar) < Right::See {
            continue;
        }
        let viewer = Viewer::of(m, home, id);
        if cal::seen(&viewer, Surface::App, item).is_some_and(|i| i.detail >= Detail::Titles) {
            sees.push((id, &person.name, viewer.lists));
        }
    }
    let names_known = super::kids::learns_names(m, p, panel);
    let mut out = serde_json::Map::new();
    for list in lists {
        let readers: Vec<&(&str, &str, Vec<String>)> = sees.iter().filter(|s| s.2.contains(list)).collect();
        if readers.len() >= sees.len() {
            continue;
        }
        let mut others: Vec<&str> = readers.iter().filter(|s| s.0 != asker).map(|s| s.1).collect();
        others.sort_unstable();
        let v = if names_known {
            let more = others.len().saturating_sub(MAX_READER_NAMES);
            others.truncate(MAX_READER_NAMES);
            json!({ "names": others, "others": more })
        } else {
            json!({ "names": [], "others": others.len() })
        };
        out.insert(list.clone(), v);
    }
    (!out.is_empty()).then_some(Json::Object(out))
}

/// Adds `list_readers` to an event's answer for its asker, from the whole
/// item and the lists the answer names.
pub(crate) async fn readers_into(core: &Arc<Core>, p: &Principal, item: &Item, v: &mut Json) {
    let lists: Vec<String> = v["lists"]
        .as_array()
        .map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    if lists.is_empty() {
        return;
    }
    let panel = crate::panels::people_of(core, &p.home).await.contains(&p.person);
    let m = lock(&core.model);
    if let Some(r) = list_readers(&m, p, panel, item, &lists) {
        v["list_readers"] = r;
    }
}

/// A time item as the API gives it, cut by [`cal::seen`] already. An
/// all-day item's days are those of its own zone, else the home's (`home`):
/// its start is that day's midnight there, its end the next day's after its
/// last.
pub(crate) fn item_json(i: &Item, can: bool, home: &homesm_base::tz::TimeZone) -> Json {
    let own = i.zone.as_deref().and_then(homesm_base::tz::TimeZone::named);
    let tz = own.as_ref().unwrap_or(home);
    let date = |t: i64, end: bool| -> Json {
        if i.all_day {
            json!(store::date_text(tz.local_day(t) - i64::from(end)))
        } else {
            json!(format_rfc3339(t))
        }
    };
    let mut v = json!({
        "kind": match i.kind { ItemKind::Event => "event", ItemKind::Holiday => "holiday" },
        "calendar": i.calendar, "event": i.event, "occurrence": i.occurrence,
        "starts": date(i.starts, false), "ends": date(i.ends, true), "all_day": i.all_day,
        "detail": i.detail.as_str(), "busy": i.busy,
    });
    if let Some(u) = &i.uid {
        v["uid"] = json!(u);
    }
    if let Some(z) = &i.zone {
        v["zone"] = json!(z);
    }
    if let Some(t) = &i.title {
        v["title"] = json!(t);
    }
    if let Some(p) = &i.place {
        v["place"] = json!(p);
    }
    if let Some(z) = &i.place_zone {
        v["place_zone"] = json!(z);
    }
    if let Some(pt) = i.place_point {
        v["place_point"] = point_json(pt);
    }
    if let Some(z) = &i.end_zone {
        v["end_zone"] = json!(z);
    }
    if !i.people.is_empty() {
        v["people"] = json!(i.people);
    }
    if !i.tags.is_empty() {
        v["tags"] = json!(i.tags);
    }
    if let Some(s) = &i.status {
        v["status"] = json!(s);
    }
    if let Some(c) = &i.colour {
        v["colour"] = json!(c);
    }
    if let Some(o) = i.origin.as_ref().and_then(store::origin_json) {
        v["origin"] = o;
    }
    if i.meeting {
        v["meeting"] = json!(true);
    }
    if i.declined {
        v["declined"] = json!(true);
    }
    if i.repeats {
        v["repeats"] = json!(true);
    }
    if i.changed {
        v["changed"] = json!(true);
    }
    if !i.also_in.is_empty() {
        v["also_in"] = json!(i.also_in);
    }
    marks_json(&mut v, &i.marks);
    let editable = can && i.detail == Detail::Full && !(i.meeting && i.synced) && i.kind == ItemKind::Event;
    v["can"] = json!(if editable {
        vec!["edit", "move", "remove"]
    } else {
        Vec::new()
    });
    v
}

/// The occurrences of calendars from `from` to `to`, whole: from the index
/// when the range lies inside it, else calendars kept in HomeSM from
/// `home.db` and synced ones from their module (`calendar.range`), or the
/// part of them the index holds when it does not run. The second number
/// says some calendar held more than `max`.
pub(crate) async fn occurrences(
    core: &Arc<Core>,
    ids: &[String],
    from: i64,
    to: i64,
    max: usize,
) -> (Vec<Occurrence>, bool) {
    let mut out = Vec::new();
    let mut more = false;
    let cals: Vec<(String, Cal)> = {
        let c = lock(&core.calendars);
        ids.iter()
            .filter_map(|id| c.cals.get(id).map(|x| (id.clone(), x.clone())))
            .collect()
    };
    for (id, x) in cals {
        let inside = lock(&core.calendars)
            .index
            .get(&x.home)
            .is_some_and(|h| h.from <= from && to <= h.to && h.left_out(&id) == 0);
        if inside {
            let f = cal::Filter {
                calendars: vec![id.clone()],
                copies: true,
                ..cal::Filter::default()
            };
            let c = lock(&core.calendars);
            if let Some(h) = c.index.get(&x.home) {
                out.extend(cal::horizon(h, from, to, &f));
            }
            continue;
        }
        if x.kept() {
            let id2 = id.clone();
            let rows = core
                .db
                .call(move |dbs| store::of_calendar(&dbs.home, &id2, Some((from, to)), false))
                .await
                .unwrap_or_default();
            let tz = core.home_time_zone(&x.home);
            let skips = super::Skips::of(core, &x.home, from, to);
            let (mut list, _) = super::expand_rows(&rows, &x.sharing.people, &tz, &skips, from, to);
            if list.len() > max {
                more = true;
                list.sort_by_key(|o| o.occurrence.starts);
                list.truncate(max);
            }
            out.extend(list);
            continue;
        }
        let mid = lock(&core.model)
            .devices
            .get(&id)
            .map(|d| d.module_device.clone());
        let got = match mid {
            Some(mid) if core.host.is_running(&x.module) => {
                super::range_of(core, &x.module, &mid, from, to, max as u32).await
            }
            _ => None,
        };
        match got {
            Some((list, _)) => {
                if list.len() >= max {
                    more = true;
                }
                let c = lock(&core.calendars);
                out.extend(list.into_iter().map(|o| c.synced_occurrence(&id, o)));
            }
            None => {
                let f = cal::Filter {
                    calendars: vec![id.clone()],
                    copies: true,
                    ..cal::Filter::default()
                };
                let c = lock(&core.calendars);
                if let Some(h) = c.index.get(&x.home) {
                    out.extend(cal::horizon(h, from, to, &f));
                }
            }
        }
    }
    (out, more)
}

/// Items seen by the asker, the same event in several calendars once (by
/// UID, or a copy's original), in the calendars' order.
pub(crate) fn seen_items(
    core: &Core,
    a_viewer: &Viewer,
    order: &[String],
    list: Vec<Occurrence>,
    people: &[String],
) -> Vec<(Item, bool)> {
    seen_items_on(core, a_viewer, Surface::App, order, list, people)
}

/// [`seen_items`] on a surface (a speaker's).
pub(crate) fn seen_items_on(
    core: &Core,
    a_viewer: &Viewer,
    surface: Surface,
    order: &[String],
    list: Vec<Occurrence>,
    people: &[String],
) -> Vec<(Item, bool)> {
    let cals: HashMap<String, Cal> = {
        let c = lock(&core.calendars);
        order
            .iter()
            .filter_map(|id| c.cals.get(id).map(|x| (id.clone(), x.clone())))
            .collect()
    };
    let rank: HashMap<&str, usize> = order.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    let mut list = list;
    list.sort_by_key(|o| {
        (
            o.occurrence.starts,
            rank.get(o.calendar.as_str()).copied().unwrap_or(usize::MAX),
        )
    });
    let mut out: Vec<(Item, bool)> = Vec::new();
    let mut by_key: HashMap<(String, i64), usize> = HashMap::new();
    for o in list {
        let Some(x) = cals.get(&o.calendar) else { continue };
        let key = o
            .occurrence
            .copy_of
            .clone()
            .or_else(|| o.occurrence.uid.clone())
            .map(|u| (u, o.occurrence.starts));
        let item = cal::item_from(o, &x.sharing, x.colour.as_deref(), !x.kept());
        let Some(mut s) = cal::seen(a_viewer, surface, &item) else {
            continue;
        };
        if !people.is_empty() {
            let mine = x
                .sharing
                .owner
                .person()
                .is_some_and(|p| people.iter().any(|q| q == p))
                || x.sharing.people.iter().any(|p| people.contains(p))
                || (s.detail == Detail::Full && s.people.iter().any(|p| people.contains(p)));
            if !mine {
                continue;
            }
        }
        if let Some(k) = &key
            && let Some(i) = by_key.get(k)
            && let Some((first, _)) = out.get_mut(*i)
        {
            if !first.also_in.contains(&s.calendar) && first.calendar != s.calendar {
                first.also_in.push(s.calendar.clone());
            }
            continue;
        }
        if let Some(k) = key {
            by_key.insert(k, out.len());
        }
        let can = {
            let m = lock(&core.model);
            a_viewer
                .person
                .as_deref()
                .and_then(|p| m.people.get(p).map(|x| (p, x.rights.clone())))
                .is_some_and(|(p, r)| {
                    m.right_of(Some(p), &r, &item.calendar) >= Right::Control
                        && !super::kids::barred(&m, &x.home, p, &item.calendar)
                })
        } && x.sharing.level(a_viewer.person.as_deref(), &a_viewer.groups) == Level::Full;
        s.also_in.clear();
        out.push((s, can));
    }
    out
}

#[derive(Deserialize)]
struct ItemsQuery {
    from: String,
    to: String,
    calendars: Option<String>,
    people: Option<String>,
    layers: Option<String>,
    /// The items as a speaker may say them.
    speaker: Option<bool>,
}

/// The calendars a request names that the asker sees; all they see when
/// it names none.
fn asked(core: &Core, p: &Principal, list: Option<&str>) -> Result<Vec<String>, ApiError> {
    let all = visible(core, p);
    let Some(l) = list.filter(|l| !l.is_empty()) else {
        return Ok(all);
    };
    let names: Vec<&str> = l.split(',').map(str::trim).collect();
    if names.len() > MAX_ASKED_CALENDARS {
        return Err(ApiError::invalid("calendars", "at most 60"));
    }
    Ok(all
        .into_iter()
        .filter(|id| names.contains(&id.as_str()))
        .collect())
}

fn asked_layers(list: Option<&str>) -> (bool, bool) {
    match list {
        None => (true, true),
        Some(l) => (
            l.split(',').any(|x| x.trim() == "events"),
            l.split(',').any(|x| x.trim() == "holidays"),
        ),
    }
}

fn asked_people(list: Option<&str>) -> Result<Vec<String>, ApiError> {
    let v: Vec<String> = list
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
        .collect();
    if v.len() > MAX_ASKED_PEOPLE {
        return Err(ApiError::invalid("people", "at most 20"));
    }
    Ok(v)
}

/// The holiday layers' days as items, with the layer each is in.
fn holiday_items(
    core: &Core,
    p: &Principal,
    headers: &HeaderMap,
    from: i64,
    to: i64,
    asked: Option<&str>,
) -> Vec<Item> {
    let lang = language(core, p, headers);
    let names: Option<Vec<&str>> = asked
        .filter(|l| !l.is_empty())
        .map(|l| l.split(',').map(str::trim).collect());
    let sharing = Arc::new(cal::Sharing::home());
    let tz = core.home_time_zone(&p.home);
    let (a, b) = (tz.local_day(from), tz.local_day((to - 1).max(from)));
    crate::holidays::layer(core, &p.home, Some(&p.person), a, b)
        .into_iter()
        .filter_map(|(area, d)| {
            let id = format!("holidays:{area}");
            if names.as_ref().is_some_and(|n| !n.contains(&id.as_str())) {
                return None;
            }
            let tz = core.home_time_zone(&p.home);
            let doc = core.holidays.store.country(&d.country);
            let name = doc
                .as_ref()
                .map_or_else(|| d.id.to_string(), |doc| d.name_in(&lang, &doc.languages));
            Some(Item {
                kind: ItemKind::Holiday,
                calendar: id,
                event: d.id.to_string(),
                occurrence: format!("{}~{}", d.id, kept::rid(When::Day(d.date))),
                uid: None,
                starts: tz.at_day_time(d.date, 0),
                ends: tz.at_day_time(d.date + 1, 0),
                all_day: true,
                zone: None,
                title: Some(name.chars().take(100).collect()),
                place: None,
                place_zone: None,
                place_point: None,
                end_zone: None,
                people: Vec::new(),
                tags: Vec::new(),
                status: None,
                busy: false,
                private: false,
                reminders: Vec::new(),
                marks: Default::default(),
                created_by: None,
                colour: None,
                origin: None,
                meeting: false,
                declined: false,
                repeats: false,
                changed: false,
                also_in: Vec::new(),
                synced: false,
                detail: Detail::Full,
                sharing: sharing.clone(),
            })
        })
        .chain(
            // School holidays, each period one item over its days.
            crate::holidays::school_layer(core, &p.home, Some(&p.person), a, b)
                .into_iter()
                .filter_map(|(area, s, langs)| {
                    let id = format!("holidays:{area}");
                    if names.as_ref().is_some_and(|n| !n.contains(&id.as_str())) {
                        return None;
                    }
                    let event = format!("{SCHOOL}{}", kept::rid(When::Day(s.from)));
                    Some(Item {
                        kind: ItemKind::Holiday,
                        calendar: id,
                        occurrence: event.clone(),
                        event,
                        uid: None,
                        starts: tz.at_day_time(s.from, 0),
                        ends: tz.at_day_time(s.until + 1, 0),
                        all_day: true,
                        zone: None,
                        title: Some(s.name_in(&lang, &langs).chars().take(100).collect()),
                        place: None,
                        place_zone: None,
                        place_point: None,
                        end_zone: None,
                        people: Vec::new(),
                        tags: Vec::new(),
                        status: None,
                        busy: false,
                        private: false,
                        reminders: Vec::new(),
                        marks: Default::default(),
                        created_by: None,
                        colour: None,
                        origin: None,
                        meeting: false,
                        declined: false,
                        repeats: false,
                        changed: false,
                        also_in: Vec::new(),
                        synced: false,
                        detail: Detail::Full,
                        sharing: sharing.clone(),
                    })
                }),
        )
        .collect()
}

/// The event id of a school holiday on the holiday layer: `school_` and its
/// first day.
pub(crate) const SCHOOL: &str = "school_";

fn holiday_facts(core: &Core, p: &Principal, i: &Item) -> Json {
    if i.event.starts_with(SCHOOL) {
        return json!({ "holiday_kind": "school", "off": false });
    }
    let zone = core.home_time_zone(&p.home);
    let area = i.calendar.trim_start_matches("holidays:");
    let day = zone.local_day(i.starts);
    let d = crate::holidays::layer(core, &p.home, Some(&p.person), day, day)
        .into_iter()
        .find(|(a, d)| a == area && d.date == day && *d.id == *i.event)
        .map(|(_, d)| d);
    match d {
        Some(d) => {
            let mut v = json!({ "holiday_kind": d.kind.as_str(), "off": d.off, "area": &*d.area });
            if let Some(homesm_holidays::Part::From(t)) = d.part {
                v["from"] = json!(format!("{:02}:{:02}", t / 60, t % 60));
            }
            v
        }
        None => json!({ "holiday_kind": "public", "off": false }),
    }
}

async fn items_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    headers: HeaderMap,
    Query(q): Query<ItemsQuery>,
) -> R {
    let from = parse_rfc3339(&q.from).ok_or_else(|| ApiError::invalid("from", "an instant"))?;
    let to = parse_rfc3339(&q.to).ok_or_else(|| ApiError::invalid("to", "an instant"))?;
    if to <= from || to - from > MAX_ITEMS_DAYS * DAY {
        return Err(ApiError::invalid(
            "to",
            "after from, and at most 92 days after it",
        ));
    }
    let ids = asked(&core, &p, q.calendars.as_deref())?;
    let people = asked_people(q.people.as_deref())?;
    let (events, holidays) = asked_layers(q.layers.as_deref());
    let viewer = viewer_of(&core, &p);
    let mut items: Vec<(Item, bool)> = Vec::new();
    let mut more = false;
    if events {
        let (list, m) = occurrences(&core, &ids, from, to, MAX_ITEMS + 1).await;
        more |= m;
        let surface = if q.speaker == Some(true) {
            Surface::Speaker
        } else {
            Surface::App
        };
        items = seen_items_on(&core, &viewer, surface, &ids, list, &people);
        // What the asker may do follows this request's own rights too: a
        // token's narrower ones, not only its person's.
        let m = lock(&core.model);
        for (i, can) in items.iter_mut() {
            *can = *can && surface == Surface::App && p.device_right(&m, &i.calendar) >= Right::Control;
        }
    }
    if holidays && people.is_empty() {
        items.extend(
            holiday_items(&core, &p, &headers, from, to, q.calendars.as_deref())
                .into_iter()
                .map(|i| (i, false)),
        );
    }
    items.sort_by_key(|(i, _)| (i.starts, i.ends));
    if items.len() > MAX_ITEMS {
        more = true;
        items.truncate(MAX_ITEMS);
    }
    let tz = core.home_time_zone(&p.home);
    let list: Vec<Json> = items
        .iter()
        .map(|(i, can)| {
            let mut v = item_json(i, *can, &tz);
            if i.kind == ItemKind::Holiday {
                v["holiday"] = holiday_facts(&core, &p, i);
            }
            v
        })
        .collect();
    shown(
        &core,
        &p,
        StatusCode::OK,
        json!({ "from": format_rfc3339(from), "to": format_rfc3339(to), "items": list, "more": more }),
    )
    .await
}

#[derive(Deserialize)]
struct DaysQuery {
    from: String,
    to: String,
    calendars: Option<String>,
    people: Option<String>,
    layers: Option<String>,
}

async fn days_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    headers: HeaderMap,
    Query(q): Query<DaysQuery>,
) -> R {
    let a = crate::hours::day_of(&q.from).ok_or_else(|| ApiError::invalid("from", "a date"))?;
    let b = crate::hours::day_of(&q.to).ok_or_else(|| ApiError::invalid("to", "a date"))?;
    if b < a || b - a >= MAX_DAYS {
        return Err(ApiError::invalid("to", "from or after it, and at most 400 days"));
    }
    let tz = core.home_time_zone(&p.home);
    let (from, to) = (tz.at_day_time(a, 0), tz.at_day_time(b + 1, 0));
    let ids = asked(&core, &p, q.calendars.as_deref())?;
    let people = asked_people(q.people.as_deref())?;
    let (events, holidays) = asked_layers(q.layers.as_deref());
    let viewer = viewer_of(&core, &p);
    let mut counts: Vec<HashMap<String, u32>> = vec![HashMap::new(); (b - a + 1) as usize];
    let mut many_from = i64::MAX;
    if events {
        let (list, more) = occurrences(&core, &ids, from, to, MAX_DAY_OCCURRENCES).await;
        let items = seen_items(&core, &viewer, &ids, list, &people);
        let mut n = 0usize;
        for (i, _) in &items {
            n += 1;
            let first = tz.local_day(i.starts).max(a);
            if n > MAX_DAY_OCCURRENCES {
                many_from = many_from.min(first);
                break;
            }
            let last = tz.local_day((i.ends - 1).max(i.starts)).min(b);
            for d in first..=last {
                if let Some(c) = counts.get_mut((d - a) as usize) {
                    *c.entry(i.calendar.clone()).or_default() += 1;
                }
            }
        }
        if more && let Some((i, _)) = items.last() {
            many_from = many_from.min(tz.local_day(i.starts));
        }
    }
    let mut names: HashMap<i64, Vec<String>> = HashMap::new();
    if holidays {
        for i in holiday_items(&core, &p, &headers, from, to - 1, q.calendars.as_deref()) {
            let first = tz.local_day(i.starts).max(a);
            let last = tz.local_day((i.ends - 1).max(i.starts)).min(b);
            for d in first..=last {
                let l = names.entry(d).or_default();
                if l.len() < 10
                    && let Some(t) = &i.title
                    && !l.contains(t)
                {
                    l.push(t.clone());
                }
            }
        }
    }
    // Each day's type: the person's own when `people` names one, read
    // at the asker's level, else the home's.
    let reader = homesm_rules::Reader {
        person: (!p.person.is_empty()).then(|| p.person.clone()),
        trusted_only: false,
    };
    let whose = (people.len() == 1).then(|| people[0].clone());
    // What the day types need is copied with the model held; the days are
    // worked out with it let go.
    let facts = {
        let m = lock(&core.model);
        crate::automation::calendar::DayFacts::of(&core, &m, &p.home, &reader, whose.as_deref(), from, to)
    };
    let types: Vec<homesm_rules::DayType> = (a..=b)
        .map(|d| homesm_rules::calendar::day_type_of(&facts.types(&core, d)))
        .collect();
    let days: Vec<Json> = (a..=b)
        .map(|d| {
            let mut v = json!({ "date": store::date_text(d) });
            if d >= many_from {
                v["many"] = json!(true);
            } else if let Some(c) = counts.get((d - a) as usize).filter(|c| !c.is_empty()) {
                v["counts"] = json!(c);
            }
            if let Some(n) = names.get(&d) {
                v["holidays"] = json!(n);
            }
            if let Some(t) = types.get((d - a) as usize) {
                v["day_type"] = json!(t.as_str());
            }
            v
        })
        .collect();
    answer(
        StatusCode::OK,
        json!({ "from": q.from, "to": q.to, "days": days }),
    )
}

#[derive(Deserialize)]
struct RangeQuery {
    from: String,
    to: String,
}

async fn occurrences_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<RangeQuery>,
) -> R {
    may(&core, &p, &id, Right::See)?;
    let from = parse_rfc3339(&q.from).ok_or_else(|| ApiError::invalid("from", "an instant"))?;
    let to = parse_rfc3339(&q.to).ok_or_else(|| ApiError::invalid("to", "an instant"))?;
    if to <= from || to - from > MAX_ITEMS_DAYS * DAY {
        return Err(ApiError::invalid(
            "to",
            "after from, and at most 92 days after it",
        ));
    }
    let (list, mut more) = occurrences(&core, std::slice::from_ref(&id), from, to, MAX_OCCURRENCES + 1).await;
    let viewer = viewer_of(&core, &p);
    let mut items = seen_items(&core, &viewer, std::slice::from_ref(&id), list, &[]);
    if items.len() > MAX_OCCURRENCES {
        more = true;
        items.truncate(MAX_OCCURRENCES);
    }
    let list: Vec<Json> = items
        .iter()
        .map(|(i, _)| {
            json!({
                "title": i.title.clone().unwrap_or_default(), "detail": i.detail.as_str(),
                "starts": format_rfc3339(i.starts), "ends": format_rfc3339(i.ends), "all_day": i.all_day,
                "event": i.event, "occurrence": i.occurrence,
            })
        })
        .collect();
    let mut v = json!({ "from": q.from, "to": q.to, "occurrences": list });
    if more {
        v["more"] = json!(true);
    }
    answer(StatusCode::OK, v)
}

// ------------------------------------------------------------------ events

/// The asker may write into a calendar kept in HomeSM; a synced one's
/// events are written by its module.
fn writer(a: &Asker, p: &Principal) -> Result<Writer, ApiError> {
    if !a.cal.kept() {
        return Err(ApiError::unsupported(
            "a synced calendar's events are written through its module",
        ));
    }
    if a.level != Level::Full {
        return Err(ApiError::forbidden("you see this calendar below full"));
    }
    if a.cal.sharing.hidden {
        return Err(ApiError::not_found("calendar"));
    }
    Ok(Writer {
        person: Some(p.person.clone()),
        cause: Some(p.cause()),
    })
}

async fn event_add(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(mut b): Body<Change>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    if !a.cal.kept() {
        return super::synced::add(&core, &p, &a, &id, &b).await;
    }
    let w = writer(&a, &p)?;
    if let Some(asked) = &b.lists {
        let m = lock(&core.model);
        b.lists = Some(edit::merged_lists(&m, &a.cal.home, asked, &[], &a.viewer.lists)?);
    }
    if let Some(list) = &b.also_in {
        super::copies::may_copy(&core, &p, list, &[])?;
    }
    let row = edit::add(&core, &id, &b, &w).await?;
    let tz = core.home_time_zone(&a.cal.home);
    let mut j = event_json(&row, &a, Surface::App, &tz).unwrap_or(Json::Null);
    readers_into(&core, &p, &row_item(&row, &a.cal), &mut j).await;
    shown(&core, &p, StatusCode::CREATED, j).await
}

async fn event_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, event)): Path<(String, String)>,
) -> R {
    let a = may(&core, &p, &id, Right::See)?;
    if !a.cal.kept() {
        return super::synced::get(&core, &p, &a, &id, &event).await;
    }
    let row = edit::read(&core, &id, &event).await?;
    let tz = core.home_time_zone(&a.cal.home);
    let mut v = event_json(&row, &a, Surface::App, &tz).ok_or_else(|| ApiError::not_found("event"))?;
    readers_into(&core, &p, &row_item(&row, &a.cal), &mut v).await;
    shown(&core, &p, StatusCode::OK, v).await
}

#[derive(Deserialize)]
struct OccurrenceQuery {
    occurrence: Option<String>,
    scope: Option<String>,
}

/// An event the asker sees below `full` is never changed.
async fn whole_for(core: &Arc<Core>, a: &Asker, id: &str, event: &str) -> Result<Row, ApiError> {
    let row = edit::read(core, id, event).await?;
    let item = row_item(&row, &a.cal);
    match cal::seen(&a.viewer, Surface::App, &item) {
        Some(i) if i.detail == Detail::Full => Ok(row),
        Some(_) => Err(ApiError::forbidden("you see this event below full")),
        None => Err(ApiError::not_found("event")),
    }
}

async fn event_patch(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, event)): Path<(String, String)>,
    Query(q): Query<OccurrenceQuery>,
    Body(mut b): Body<Change>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    let scope = Scope::parse(q.scope.as_deref())?;
    if !a.cal.kept() {
        return super::synced::change(&core, &p, &a, &id, &event, q.occurrence.as_deref(), scope, &b).await;
    }
    let w = writer(&a, &p)?;
    let old = whole_for(&core, &a, &id, &event).await?;
    // Links to lists the asker may not see stay as they are.
    if let Some(asked) = &b.lists {
        let m = lock(&core.model);
        b.lists = Some(edit::merged_lists(
            &m,
            &a.cal.home,
            asked,
            &old.marks.lists,
            &a.viewer.lists,
        )?);
    }
    if let Some(list) = &b.also_in {
        super::copies::may_copy(&core, &p, list, &old.copies)?;
    }
    let row = edit::change(&core, &id, &event, q.occurrence.as_deref(), scope, &b, &w).await?;
    let tz = core.home_time_zone(&a.cal.home);
    let mut v = event_json(&row, &a, Surface::App, &tz).unwrap_or(Json::Null);
    readers_into(&core, &p, &row_item(&row, &a.cal), &mut v).await;
    shown(&core, &p, StatusCode::OK, v).await
}

async fn event_delete(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, event)): Path<(String, String)>,
    Query(q): Query<OccurrenceQuery>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    let scope = Scope::parse(q.scope.as_deref())?;
    if !a.cal.kept() {
        return super::synced::remove(&core, &p, &a, &id, &event, q.occurrence.as_deref(), scope).await;
    }
    let w = writer(&a, &p)?;
    whole_for(&core, &a, &id, &event).await?;
    let removed = edit::remove(&core, &id, &event, q.occurrence.as_deref(), scope, &w).await?;
    let undo = lock(&core.calendars).keep(&id, removed, now_ms());
    answer(StatusCode::OK, json!({ "undo": undo }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoIn {
    undo: String,
}

/// Undoes the removal of an event within [`super::UNDO_FOR`], for those
/// who may change the calendar.
async fn undo_post(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<UndoIn>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    let w = writer(&a, &p)?;
    let removed = lock(&core.calendars)
        .take(&id, &b.undo, now_ms())
        .ok_or_else(|| ApiError::not_found("undo: it is unknown, or more than 30 s have passed"))?;
    let row = edit::undo(&core, &id, removed, &w).await?;
    let tz = core.home_time_zone(&a.cal.home);
    shown(
        &core,
        &p,
        StatusCode::OK,
        event_json(&row, &a, Surface::App, &tz).unwrap_or(Json::Null),
    )
    .await
}

async fn event_restore(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path((id, event)): Path<(String, String)>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    if a.cal.kept() {
        // HomeSM keeps no other version of its own events.
        edit::read(&core, &id, &event).await?;
        return Err(ApiError::not_found("other version"));
    }
    super::synced::restore(&core, &p, &a, &id, &event).await
}

// ------------------------------------------------------------------ files

/// The days a holiday-aware repeat skips, as `EXDATE`s, from the start of
/// last year to the end of next year in the home's zone, at most 500 an
/// event. The stretch moves only at New Year, so what is served of an
/// event changes only with the event, the home's holidays, or the year,
/// and each of those moves the event's change on ([`super::skips_moved`]).
pub(crate) fn skipped_days(core: &Core, home: &str, rows: &[Row]) -> Vec<Vec<When>> {
    let tz = core.home_time_zone(home);
    let (from, to) = super::skipped_stretch(&tz, now_ms());
    let needs = rows
        .iter()
        .any(|r| r.repeat_skip.is_some() && r.event.repeat.is_some());
    let skips = if needs {
        super::Skips::of(core, home, from, to)
    } else {
        super::Skips::default()
    };
    let mut zones = HashMap::new();
    rows.iter()
        .map(|r| {
            let Some(how) = r.repeat_skip.as_deref().filter(|_| r.event.repeat.is_some()) else {
                return Vec::new();
            };
            let ez = super::zone_of(&r.event, &tz, &mut zones);
            homesm_ical::expand::days_of(&r.event, &ez, from, to, &mut 200_000)
                .into_iter()
                .filter(|w| {
                    let day = match w {
                        When::Day(d) => *d,
                        When::At(t) => ez.local_day(*t),
                    };
                    skips.skips(Some(how), day)
                })
                .take(kept::MAX_SKIPPED)
                .collect()
        })
        .collect()
}

/// A calendar kept in HomeSM as iCalendar, each event at the level the
/// asker sees it, without the events they do not see.
pub(crate) async fn ics_for(
    core: &Arc<Core>,
    a: &Asker,
    id: &str,
    surface: Surface,
    alarms: bool,
    stable: bool,
) -> Result<String, ApiError> {
    let id2 = id.to_owned();
    let rows: Vec<Row> = core
        .db
        .call(move |dbs| store::of_calendar(&dbs.home, &id2, None, true))
        .await?;
    let name = lock(&core.model)
        .devices
        .get(id)
        .map(|d| d.name.clone())
        .unwrap_or_default();
    let tz = core.home_time_zone(&a.cal.home);
    let skipped = skipped_days(core, &a.cal.home, &rows);
    let shown: Vec<(usize, Shown)> = rows
        .iter()
        .enumerate()
        .filter_map(|(k, r)| {
            let s = cal::seen(&a.viewer, surface, &row_item(r, &a.cal))?;
            Some((
                k,
                match s.detail {
                    Detail::Full => Shown::Full,
                    Detail::Titles => Shown::Titles,
                    Detail::Busy => Shown::Busy,
                },
            ))
        })
        .collect();
    let items: Vec<Written> = shown
        .iter()
        .filter_map(|(k, s)| {
            Some(Written {
                event: &rows.get(*k)?.event,
                shown: *s,
                skipped: skipped.get(*k).map(Vec::as_slice).unwrap_or(&[]),
            })
        })
        .collect();
    // A feed's file stays the same while its events do (its ETag): each
    // stamped with the calendar's last change.
    let stamp = if stable {
        rows.iter().map(|r| r.changed).max().unwrap_or(0)
    } else {
        now_ms()
    };
    Ok(kept::write_shown(
        &name,
        &items,
        &tz,
        stamp,
        kept::Options {
            alarms,
            attendees: surface != Surface::Feed,
        },
    ))
}

async fn export(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let a = may(&core, &p, &id, Right::See)?;
    if !a.cal.kept() {
        return Err(ApiError::unsupported(
            "only a calendar kept in HomeSM is written out",
        ));
    }
    let text = ics_for(&core, &a, &id, Surface::App, true, false).await?;
    let name: String = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.name.clone())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .collect();
    let file = if name.trim().is_empty() {
        "calendar".to_owned()
    } else {
        name.trim().to_owned()
    };
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/calendar; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}.ics\""),
            ),
        ],
        text,
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportIn {
    ics: String,
    #[serde(default)]
    replace: bool,
}

async fn import(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<ImportIn>,
) -> R {
    let a = may(&core, &p, &id, Right::Control)?;
    let w = writer(&a, &p)?;
    if b.ics.len() > MAX_FILE {
        return Err(ApiError::invalid("/ics", "at most 1 MiB"));
    }
    // Replacing: a personal calendar's owner, or Control on a home one.
    if b.replace && a.cal.sharing.personal() && !a.cal.sharing.owned_by(Some(&p.person)) {
        return Err(ApiError::forbidden(
            "only the calendar's owner replaces its events",
        ));
    }
    // Replacing removes only what the asker sees whole: another person's
    // private event stays, as its removal one by one would be refused.
    let whole = |r: &super::store::Row| matches!(cal::seen(&a.viewer, Surface::App, &row_item(r, &a.cal)), Some(i) if i.detail == Detail::Full);
    let (n, left_out, kept) = edit::import(&core, &id, &b.ics, b.replace, &whole, &w).await?;
    answer(
        StatusCode::OK,
        json!({ "added": n, "left_out": left_out, "kept": kept }),
    )
}

// ------------------------------------------------------------------ the person's view and the home's settings

/// The view of a person who never saved one: "Family" names no calendar
/// and no person, so it shows every calendar they see, those added later
/// too; "Me" names the person. Each name is in the person's language.
fn default_view(core: &Core, p: &Principal, headers: &HeaderMap) -> Json {
    let lang = language(core, p, headers);
    let family = homesm_words::text(&lang, key!("calendar.set_family"));
    let me = homesm_words::text(&lang, key!("calendar.set_me"));
    json!({
        "format": 1,
        "sets": [
            { "id": "family", "name": family, "calendars": [] },
            { "id": "me", "name": me, "calendars": [], "people": [p.person] },
        ],
    })
}

async fn view_get(State(core): State<Arc<Core>>, Auth(p): Auth, headers: HeaderMap) -> R {
    let key = (p.home.clone(), p.person.clone());
    let held = lock(&core.calendars).views.get(&key).map(|(doc, _)| doc.clone());
    if let Some(mut doc) = held {
        drop_gone(&core, &p, &mut doc);
        super::kids::kids_default(&core, &p, &mut doc);
        return answer(StatusCode::OK, doc);
    }
    let (h, person) = key;
    let doc: Option<String> = core
        .db
        .call(move |dbs| {
            Ok(dbs
                .home
                .query_row(
                    "SELECT doc FROM calendar_view WHERE home = ?1 AND person = ?2",
                    params![h, person],
                    |r| r.get(0),
                )
                .ok())
        })
        .await?;
    let mut v = doc
        .and_then(|d| serde_json::from_str::<Json>(&d).ok())
        .unwrap_or_else(|| default_view(&core, &p, &headers));
    drop_gone(&core, &p, &mut v);
    super::kids::kids_default(&core, &p, &mut v);
    answer(StatusCode::OK, v)
}

/// Leaves out of a view's sets what is gone: a calendar the person no longer
/// sees (removed, hidden from them since, or a holiday layer that went:
/// school holidays turned off, an area changed) and a person who is not of
/// the home any more, shown or hidden. The person themself stays: their "Me"
/// is theirs in a home they only visit too. Read and saved alike, so that
/// nothing gone ever keeps a view from being saved.
fn drop_gone(core: &Core, p: &Principal, v: &mut Json) {
    let seen: HashSet<String> = visible(core, p).into_iter().collect();
    let layers = layer_ids(core, &p.home, &p.person);
    let m = lock(&core.model);
    let calendar = |c: &str| seen.contains(c) || layers.iter().any(|l| l == c);
    let person = |x: &str| x == p.person || edit::of_home(&m, &p.home, x);
    for s in v
        .get_mut("sets")
        .and_then(Json::as_array_mut)
        .into_iter()
        .flatten()
    {
        let named = names_any(s);
        for (key, here) in [
            ("calendars", &calendar as &dyn Fn(&str) -> bool),
            ("people", &person),
            ("without", &person),
        ] {
            if let Some(list) = s.get_mut(key).and_then(Json::as_array_mut) {
                list.retain(|x| x.as_str().is_none_or(here));
            }
        }
        if named {
            nothing_left(s);
        }
    }
}

/// Whether a set names a calendar or a person.
fn names_any(s: &Json) -> bool {
    ["calendars", "people"]
        .iter()
        .any(|k| s.get(k).and_then(Json::as_array).is_some_and(|l| !l.is_empty()))
}

/// A set that named something, all of it gone now, shows nothing: a set
/// that names nothing would show every calendar.
fn nothing_left(s: &mut Json) {
    if !names_any(s) {
        s["nothing"] = json!(true);
    }
}

/// A person's view, checked: its shape, and only calendars and people the
/// person sees. One gone is left out of its set, not refused, so that the
/// rest of the view is kept.
fn check_view(core: &Core, p: &Principal, v: &mut Json) -> Result<(), ApiError> {
    drop_gone(core, p, v);
    let o = v
        .as_object()
        .ok_or_else(|| ApiError::invalid("", "a CalendarView"))?;
    if o.keys()
        .any(|k| !matches!(k.as_str(), "format" | "sets" | "last" | "settings"))
    {
        return Err(ApiError::invalid("", "format, sets, last and settings only"));
    }
    if o.get("format") != Some(&json!(1)) {
        return Err(ApiError::invalid("/format", "1"));
    }
    let sets = o
        .get("sets")
        .and_then(Json::as_array)
        .ok_or_else(|| ApiError::invalid("/sets", "a list"))?;
    if sets.len() > 20 {
        return Err(ApiError::invalid("/sets", "at most 20"));
    }
    for (i, s) in sets.iter().enumerate() {
        let at = format!("/sets/{i}");
        let id_ok = s["id"].as_str().is_some_and(|x| {
            (1..=32).contains(&x.len())
                && x.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
        let name_ok = s["name"]
            .as_str()
            .is_some_and(|x| (1..=40).contains(&x.chars().count()));
        if !id_ok || !name_ok {
            return Err(ApiError::invalid(at, "an id and a name"));
        }
        let cals = s["calendars"]
            .as_array()
            .ok_or_else(|| ApiError::invalid(format!("{at}/calendars"), "a list"))?;
        if cals.len() > 60 {
            return Err(ApiError::invalid(format!("{at}/calendars"), "at most 60"));
        }
        for (k, c) in cals.iter().enumerate() {
            if !c.is_string() {
                return Err(ApiError::invalid(
                    format!("{at}/calendars/{k}"),
                    "a calendar you see",
                ));
            }
        }
        for key in ["people", "without"] {
            if s.get(key).is_some_and(|x| {
                !x.as_array()
                    .is_some_and(|l| l.len() <= 20 && l.iter().all(Json::is_string))
            }) {
                return Err(ApiError::invalid(
                    format!("{at}/{key}"),
                    "at most 20 people of this home",
                ));
            }
        }
        if let Some(nothing) = s.get("nothing") {
            match nothing.as_bool() {
                Some(true) if names_any(s) => {
                    return Err(ApiError::invalid(
                        format!("{at}/nothing"),
                        "only in a set that names neither a calendar nor a person",
                    ));
                }
                Some(_) => {}
                None => {
                    return Err(ApiError::invalid(format!("{at}/nothing"), "true or false"));
                }
            }
        }
    }
    if let Some(last) = o.get("last")
        && last.to_string().len() > 2048
    {
        return Err(ApiError::invalid("/last", "at most 2 KiB"));
    }
    Ok(())
}

async fn view_put(State(core): State<Arc<Core>>, Auth(p): Auth, Body(mut v): Body<Json>) -> R {
    if v.to_string().len() > MAX_VIEW {
        return Err(ApiError::invalid("", "at most 16 KiB"));
    }
    check_view(&core, &p, &mut v)?;
    let key = (p.home.clone(), p.person.clone());
    let now = now_ms();
    // Only its last view changed, within a minute of the last write: kept
    // in memory, the newest written with the next write.
    let held = {
        let c = lock(&core.calendars);
        c.views.get(&key).cloned()
    };
    let only_last = held.as_ref().is_some_and(|(old, at)| {
        now - at < VIEW_EVERY && old.get("sets") == v.get("sets") && old.get("settings") == v.get("settings")
    });
    if only_last {
        if let Some(x) = lock(&core.calendars).views.get_mut(&key) {
            x.0 = v.clone();
        }
        return answer(StatusCode::OK, v);
    }
    let (h, person, doc) = (p.home.clone(), p.person.clone(), v.to_string());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO calendar_view (home, person, doc, changed) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(home, person) DO UPDATE SET doc = ?3, changed = ?4",
                    params![h, person, doc, now],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut c = lock(&core.calendars);
        if c.views.len() >= 1_000 {
            c.views.clear();
        }
        c.views.insert(key, (v.clone(), now));
    }
    answer(StatusCode::OK, v)
}

async fn settings_get(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    let l = lock(&core.calendars)
        .personal_level
        .get(&p.home)
        .copied()
        .unwrap_or(Level::Busy);
    answer(StatusCode::OK, json!({ "personal_level": l.as_str() }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsIn {
    personal_level: Option<String>,
}

async fn settings_patch(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<SettingsIn>) -> R {
    if !p.is_admin() && p.rights.home < Right::Configure {
        return Err(ApiError::forbidden("you may not configure the home"));
    }
    let l = match b.personal_level.as_deref() {
        Some(x) => Level::parse(x)
            .ok_or_else(|| ApiError::invalid("/personal_level", "full, titles, busy or hidden"))?,
        None => lock(&core.calendars)
            .personal_level
            .get(&p.home)
            .copied()
            .unwrap_or(Level::Busy),
    };
    let home = p.home.clone();
    let by = p.person.clone();
    let doc = json!({ "format": 1, "personal_level": l.as_str() }).to_string();
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let before = super::snap_home_settings(&tx, &home);
            tx.execute(
                "INSERT INTO calendar_settings (home, doc) VALUES (?1, ?2) ON CONFLICT(home) DO UPDATE SET doc = ?2",
                params![home, doc],
            )
            .map_err(|e| e.to_string())?;
            crate::changes::record(&tx, Some(&by), "calendar_settings.changed", &home, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.calendars).personal_level.insert(p.home.clone(), l);
    // Personal calendars whose owners never set levels see the new default.
    let ids: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, x)| x.home == p.home && x.sharing.personal())
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        super::reload(&core, &id).await;
    }
    answer(StatusCode::OK, json!({ "personal_level": l.as_str() }))
}
