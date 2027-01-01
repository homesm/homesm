//! Changes to synced calendars through the calendars' API (docs/contracts/
//! api.md, "Synced calendars", "Where a change is saved"): an event added,
//! changed, removed or its other version restored is sent to the calendar's
//! module (`calsync`) as the capability's `add_event`, `change_event` or
//! `remove_event`, and answered `202` with the operation, which ends
//! `stored` once the module holds the change durably. The core refuses a
//! write the account has not allowed (`account_write_needed`) before it
//! sends one, and answers the module's refusals as the API's (`meeting`,
//! `account_write_needed`). The people and colour of a synced event are the
//! core's own (`calendar_synced`), never sent. `write_failed` from the
//! module tells the calendar's owner that a change was given up.
//!
//! Also here: Sync now (`device.refresh`, at most once a minute a
//! calendar), the account's permission to write (`allow_writing`), the
//! tab's watch (`calendar.watch`, at most once a minute a calendar) and
//! each calendar's `calendar.configure`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use homesm_base::time::{DAY, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_protocol::{self as proto, AccountWrite, RpcError};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use super::api::Asker;
use super::edit::{Change, Scope};
use super::{Cal, SYNC_MODULE};
use crate::api::{ApiError, Auth, Body, Principal};
use crate::commands::{Sender, Who};
use crate::core::{Core, lock};
use crate::model::Right;

type R = Result<Response, ApiError>;

/// How long a synced write waits for its module's first answer.
const WRITE_TIMEOUT_MS: u64 = 10_000;
/// Sync now and the tab's watch, at most once a minute a calendar.
const ASK_EVERY: i64 = MINUTE;
/// How long the tab's watch raises the polling rate.
const WATCH_FOR: i64 = 5 * MINUTE;
/// Calendars whose last Sync now and watch are remembered.
const MAX_ASKED: usize = 200;

/// When each calendar was last synced now and watched.
static ASKED: Mutex<Option<HashMap<(String, &'static str), i64>>> = Mutex::new(None);

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/calendars/{id}/sync", post(sync_now))
        .route("/calendars/{id}/allow-write", post(allow_write))
        .route("/calendar/watch", post(watch))
}

/// A module's refusal of a calendar write as the API's error.
pub fn refusal(e: RpcError) -> ApiError {
    let reason = e
        .data
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(Json::as_str)
        .map(str::to_owned);
    match (e.code, reason.as_deref()) {
        (proto::code::NOT_PERMITTED, Some("meeting")) => ApiError::new(
            StatusCode::CONFLICT,
            "meeting",
            "a meeting of a synced calendar is never changed: change it where it was made",
        ),
        (proto::code::NOT_PERMITTED, Some("account_write_needed")) => ApiError::new(
            StatusCode::CONFLICT,
            "account_write_needed",
            "the account has not allowed HomeSM to write into it yet",
        ),
        (proto::code::NOT_PERMITTED, _) => ApiError::forbidden(e.message),
        _ => ApiError::module(e),
    }
}

/// Whether the account lets HomeSM write into the calendar now.
pub fn may_write(x: &Cal) -> Result<(), ApiError> {
    match x.sync.as_ref().map(|s| s.account.write) {
        Some(AccountWrite::Granted) => Ok(()),
        Some(AccountWrite::Password) if x.edit => Ok(()),
        Some(AccountWrite::Password) => Err(ApiError::forbidden(
            "this calendar is set to show only; its owner sets it to show and edit",
        )),
        Some(AccountWrite::NotGranted) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "account_write_needed",
            "the account has not allowed HomeSM to write into it yet",
        )),
        _ => Err(ApiError::unsupported("this calendar is only read")),
    }
}

/// The capability's text of an instant or a date: whole days start at
/// midnight in `zone`; an end given as the last day ends the midnight after.
fn instant_text(s: &str, end: bool, tz: &homesm_base::tz::TimeZone) -> Result<String, ApiError> {
    if s.len() == 10 {
        let day = crate::hours::day_of(s)
            .ok_or_else(|| ApiError::invalid(if end { "/ends" } else { "/starts" }, "a date"))?;
        return Ok(format_rfc3339(tz.at_day_time(day + i64::from(end), 0)));
    }
    parse_rfc3339(s)
        .map(format_rfc3339)
        .ok_or_else(|| ApiError::invalid(if end { "/ends" } else { "/starts" }, "an instant"))
}

/// The capability's arguments of a change to a synced event: the fields a
/// synced event takes, lists as text. `people`, `colour`, `place_point`
/// and `place_zone` are the core's own, and `end_zone`, `repeat_skip` and
/// `also_in` only events kept in HomeSM have.
pub fn args_of(c: &Change, tz: &homesm_base::tz::TimeZone) -> Result<Map<String, Json>, ApiError> {
    for (f, given) in [
        ("/end_zone", c.end_zone.is_some()),
        ("/repeat_skip", c.repeat_skip.is_some()),
        ("/also_in", c.also_in.is_some()),
    ] {
        if given {
            return Err(ApiError::invalid(f, "only an event kept in HomeSM has it"));
        }
    }
    let ez = match c.zone.as_ref().and_then(|z| z.as_deref()) {
        Some(z) => homesm_base::tz::TimeZone::named(z)
            .ok_or_else(|| ApiError::invalid("/zone", "an IANA time zone"))?,
        None => tz.clone(),
    };
    let mut a = Map::new();
    if let Some(t) = &c.title {
        a.insert("title".into(), json!(t));
    }
    let all_day = c.all_day.or_else(|| c.starts.as_deref().map(|s| s.len() == 10));
    if let Some(d) = all_day {
        a.insert("all_day".into(), json!(d));
    }
    if let Some(s) = &c.starts {
        a.insert("starts".into(), json!(instant_text(s, false, &ez)?));
    }
    if let Some(s) = &c.ends {
        a.insert("ends".into(), json!(instant_text(s, true, &ez)?));
    }
    if let Some(z) = &c.zone {
        a.insert("zone".into(), json!(z.clone().unwrap_or_default()));
    }
    if let Some(r) = &c.repeat {
        a.insert("repeat".into(), json!(r.clone().unwrap_or_default()));
    }
    if let Some(x) = &c.except {
        let list = x
            .iter()
            .map(|w| instant_text(w, false, &ez))
            .collect::<Result<Vec<_>, _>>()?;
        a.insert("except".into(), json!(list.join(",")));
    }
    if let Some(n) = &c.notes {
        a.insert("notes".into(), json!(n.clone().unwrap_or_default()));
    }
    if let Some(p) = &c.place {
        a.insert("place".into(), json!(p.clone().unwrap_or_default()));
    }
    if let Some(t) = &c.tags {
        a.insert("tags".into(), json!(t.join(",")));
    }
    if let Some(s) = &c.status {
        a.insert("status".into(), json!(s));
    }
    if let Some(b) = c.busy {
        a.insert("busy".into(), json!(b));
    }
    if let Some(b) = c.private {
        a.insert("private".into(), json!(b));
    }
    if let Some(r) = &c.reminders {
        a.insert(
            "reminders".into(),
            json!(r.iter().map(u32::to_string).collect::<Vec<_>>().join(",")),
        );
    }
    Ok(a)
}

fn who_of(p: &Principal) -> Who {
    p.who()
}

/// One write into a synced calendar, as the asker: `202` with its
/// operation.
async fn send(core: &Arc<Core>, p: &Principal, id: &str, command: &str, args: Map<String, Json>) -> R {
    let op = send_op(core, p, id, command, args).await?;
    Ok((StatusCode::ACCEPTED, axum::Json(op)).into_response())
}

/// [`send`], answering the operation.
async fn send_op(
    core: &Arc<Core>,
    p: &Principal,
    id: &str,
    command: &str,
    args: Map<String, Json>,
) -> Result<Json, ApiError> {
    let op = crate::commands::command_as(
        core,
        &who_of(p),
        id,
        super::PART,
        super::CAP,
        command,
        &args,
        WRITE_TIMEOUT_MS,
        p.cause(),
        None,
        Sender::Calendar,
    )
    .await?;
    if op.get("state").and_then(Json::as_str) == Some("failed") {
        let msg = op
            .get("error")
            .and_then(Json::as_str)
            .unwrap_or("the account refused the change");
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "module_unavailable",
            msg.to_owned(),
        ));
    }
    Ok(op)
}

/// What a change asks of a synced event's people, colour, place on the
/// map, icon, star and lists, checked: each `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub(crate) struct Marked {
    people: Option<Vec<String>>,
    colour: Option<Option<String>>,
    place: Option<Option<super::places::Found>>,
    icon: Option<Option<String>>,
    star: Option<bool>,
    lists: Option<Vec<String>>,
}

impl Marked {
    fn is_empty(&self) -> bool {
        self.people.is_none()
            && self.colour.is_none()
            && self.place.is_none()
            && self.icon.is_none()
            && self.star.is_none()
            && self.lists.is_none()
    }
}

/// Checks the people, colour, place, icon, star and lists a change asks of
/// a synced event (`old`: the lists it links now; `seen`: the lists the
/// asker may see, whose links to others stay).
pub(crate) fn marked(
    core: &Core,
    home: &str,
    c: &Change,
    old: &[String],
    seen: &[String],
) -> Result<Marked, ApiError> {
    if let Some(list) = &c.people {
        if list.len() > super::MAX_PEOPLE {
            return Err(ApiError::invalid("/people", "at most 10 people"));
        }
        let m = lock(&core.model);
        if let Some((i, _)) = list
            .iter()
            .enumerate()
            .find(|(_, x)| !super::edit::of_home(&m, home, x))
        {
            return Err(ApiError::invalid(format!("/people/{i}"), "a person of this home"));
        }
    }
    if let Some(Some(col)) = &c.colour
        && !super::edit::COLOURS.contains(&col.as_str())
    {
        return Err(ApiError::invalid("/colour", "one of the colours people have"));
    }
    let place = found_of(core, home, c)?;
    let icon = match &c.icon {
        Some(Some(i)) => Some(Some(super::edit::icon_of(i)?)),
        Some(None) => Some(None),
        None => None,
    };
    let lists = match &c.lists {
        Some(asked) => {
            let m = lock(&core.model);
            Some(super::edit::merged_lists(&m, home, asked, old, seen)?)
        }
        None => None,
    };
    Ok(Marked {
        people: c.people.clone(),
        colour: c.colour.clone(),
        place,
        icon,
        star: c.star,
        lists,
    })
}

/// Keeps the people, colour, icon, star and lists of a synced event
/// (`calendar_synced`), set by one who may change it, and where its place
/// is when they found it on the map, and shows them at once. A change of
/// `lists` keeps the links to lists the asker may not see.
async fn keep_mark(
    core: &Arc<Core>,
    p: &Principal,
    id: &str,
    event: &str,
    c: &Change,
    seen: &[String],
) -> Result<bool, ApiError> {
    let (home, old) = {
        let cs = lock(&core.calendars);
        (
            cs.cals.get(id).map(|x| x.home.clone()).unwrap_or_default(),
            cs.synced
                .get(id)
                .and_then(|m| m.get(event))
                .map(|m| m.marks.lists.clone())
                .unwrap_or_default(),
        )
    };
    let asked = marked(core, &home, c, &old, seen)?;
    if asked.is_empty() {
        return Ok(false);
    }
    put_marks(core, id, event, Some(&p.person), &asked).await?;
    Ok(true)
}

/// Writes checked marks of a synced event and shows them at once.
async fn put_marks(
    core: &Arc<Core>,
    id: &str,
    event: &str,
    who: Option<&str>,
    asked: &Marked,
) -> Result<(), ApiError> {
    let home = lock(&core.calendars)
        .cals
        .get(id)
        .map(|x| x.home.clone())
        .unwrap_or_default();
    let mark = {
        let mut cs = lock(&core.calendars);
        let e = cs
            .synced
            .entry(id.to_owned())
            .or_default()
            .entry(event.to_owned())
            .or_default();
        if let Some(l) = &asked.people {
            e.people = l.clone();
        }
        if let Some(col) = &asked.colour {
            e.colour = col.clone();
        }
        if let Some(f) = &asked.place {
            e.place = f.clone();
        }
        if let Some(i) = &asked.icon {
            e.marks.icon = i.clone();
        }
        if let Some(st) = asked.star {
            e.marks.star = st;
        }
        if let Some(l) = &asked.lists {
            e.marks.lists = l.clone();
        }
        e.clone()
    };
    let (id2, ev2, who) = (id.to_owned(), event.to_owned(), who.map(str::to_owned));
    let people = (!mark.people.is_empty()).then(|| json!(mark.people).to_string());
    let colour = mark.colour.clone();
    let point = mark.place.as_ref().map(|f| f.point.to_string());
    let zone = mark.place.as_ref().and_then(|f| f.zone.clone());
    let (icon, star) = (mark.marks.icon.clone(), mark.marks.star);
    let lists = (!mark.marks.lists.is_empty()).then(|| json!(mark.marks.lists).to_string());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO calendar_synced (calendar, event, people, colour, changed, changed_by, icon, star, lists)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(calendar, event) DO UPDATE SET people = ?3, colour = ?4, changed = ?5, changed_by = ?6,
                       icon = ?7, star = ?8, lists = ?9",
                    params![id2, ev2, people, colour, now_ms(), who, icon, star as i64, lists],
                )
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "UPDATE calendar_synced SET place_point = ?3, place_zone = ?4 WHERE calendar = ?1 AND event = ?2",
                    params![id2, ev2, point, zone],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    // The index shows the event's new people and colour at once.
    {
        let mut cs = lock(&core.calendars);
        let occs: Vec<proto::CalendarOccurrence> = cs
            .index
            .get(&home)
            .map(|h| {
                h.of_calendar(id)
                    .filter(|o| o.occurrence.event == event)
                    .map(|o| o.occurrence)
                    .collect()
            })
            .unwrap_or_default();
        let list: Vec<crate::calendar::Occurrence> =
            occs.into_iter().map(|o| cs.synced_occurrence(id, o)).collect();
        if let Some(h) = cs.index.get_mut(&home) {
            h.change(id, list, &[]);
        }
    }
    let now = now_ms();
    super::changed(core, id, now - DAY, now + 400 * DAY);
    Ok(())
}

// ------------------------------------------------------------------ a new event's marks

/// New synced events' marks that wait for their account's event id, at most.
pub const MAX_PENDING_MARKS: usize = 100;
/// How long a new synced event's marks wait for its event id.
pub const PENDING_FOR: i64 = 60 * MINUTE;

/// The marks a new synced event's request carried, kept by its write's
/// operation until the module names the event (`add_event`'s result
/// `event`).
#[derive(Debug, Clone)]
pub struct PendingMarks {
    pub op: String,
    pub calendar: String,
    pub person: String,
    pub until: i64,
    asked: Marked,
}

/// Keeps a new event's marks for its write, then attaches them at once
/// when the module named the event already: whichever of this and
/// [`op_result`] finds them first attaches them.
pub(crate) async fn keep_for_op(core: &Arc<Core>, op: &str, calendar: &str, person: &str, asked: Marked) {
    let now = now_ms();
    {
        let mut c = lock(&core.calendars);
        c.pending_marks.retain(|x| x.until > now);
        while c.pending_marks.len() >= MAX_PENDING_MARKS {
            c.pending_marks.pop_front();
        }
        c.pending_marks.push_back(PendingMarks {
            op: op.to_owned(),
            calendar: calendar.to_owned(),
            person: person.to_owned(),
            until: now + PENDING_FOR,
            asked,
        });
    }
    let named = lock(&core.ops)
        .get(op)
        .and_then(|o| o.result.as_ref())
        .and_then(|r| r.get("event"))
        .and_then(homesm_base::Data::as_str)
        .map(str::to_owned);
    if let Some(event) = named {
        op_result(core, op, &event).await;
    }
}

/// The module named the event a write added (`add_event`'s result
/// `event`): the marks its request carried are attached to it.
pub async fn op_result(core: &Arc<Core>, op: &str, event: &str) {
    let found = {
        let mut c = lock(&core.calendars);
        let i = c.pending_marks.iter().position(|x| x.op == op);
        i.and_then(|i| c.pending_marks.remove(i))
    };
    let Some(p) = found else { return };
    if let Err(e) = put_marks(core, &p.calendar, event, Some(&p.person), &p.asked).await {
        tracing::warn!("calendar {}: a new event's marks: {}", p.calendar, e.message);
    }
}

/// Where a synced event's place is, as a change sets it: a point (in the
/// zone given while it is one of the home's, else the home's circle that
/// holds it), or none; a zone alone is refused, as the core keeps points.
fn found_of(core: &Core, home: &str, c: &Change) -> Result<Option<Option<super::places::Found>>, ApiError> {
    let m = lock(&core.model);
    match (&c.place_point, &c.place_zone) {
        (Some(Some(pt)), z) => {
            let point = homesm_ical::kept::Point::of(pt.latitude, pt.longitude).ok_or_else(|| {
                ApiError::invalid("/place_point", "a latitude and a longitude on the globe")
            })?;
            // A zone given that is no longer one of the home's (removed in
            // Settings › Zones) is as none: the circle that holds the point.
            let zone = match z {
                Some(Some(z)) if z.len() <= 64 && super::places::is_zone(&m, home, z) => Some(z.clone()),
                _ => super::places::zone_at(&m, home, point),
            };
            Ok(Some(Some(super::places::Found { point, zone })))
        }
        (_, Some(Some(_))) => Err(ApiError::invalid(
            "/place_zone",
            "a synced event's zone comes with its point (place_point)",
        )),
        (Some(None), _) | (_, Some(None)) => Ok(Some(None)),
        (None, None) => Ok(None),
    }
}

/// `POST /calendars/{id}/events` in a synced calendar.
pub(crate) async fn add(core: &Arc<Core>, p: &Principal, a: &Asker, id: &str, c: &Change) -> R {
    check(a)?;
    if c.title.is_none() || c.starts.is_none() {
        return Err(ApiError::invalid("/title", "a new event has a title and a start"));
    }
    // Its people, colour, point, icon, star and lists are the core's own:
    // checked now, kept with the write, and attached once the module names
    // the event.
    let asked = marked(core, &a.cal.home, c, &[], &a.viewer.lists)?;
    let tz = core.home_time_zone(&a.cal.home);
    let args = args_of(c, &tz)?;
    let op = send_op(core, p, id, "add_event", args).await?;
    if !asked.is_empty()
        && let Some(op_id) = op.get("id").and_then(Json::as_str)
    {
        keep_for_op(core, op_id, id, &p.person, asked).await;
    }
    Ok((StatusCode::ACCEPTED, axum::Json(op)).into_response())
}

fn check(a: &Asker) -> Result<(), ApiError> {
    if a.level != crate::calendar::Level::Full {
        return Err(ApiError::forbidden("you see this calendar below full"));
    }
    may_write(&a.cal)
}

/// An event the asker sees below full (a private one of someone else's) is
/// never changed, removed, restored or marked: found in the index, else as
/// its module keeps it.
async fn sees_whole(core: &Arc<Core>, a: &Asker, id: &str, event: &str) -> Result<(), ApiError> {
    let held = lock(&core.calendars)
        .index
        .get(&a.cal.home)
        .and_then(|h| h.first_of_event(id, event));
    let o = match held {
        Some(o) => o,
        None => {
            let page = whole(core, a, id, event).await?;
            let first = page
                .items
                .into_iter()
                .next()
                .ok_or_else(|| ApiError::not_found("event"))?;
            lock(&core.calendars).synced_occurrence(id, first)
        }
    };
    let item = crate::calendar::item_of(&o, &a.cal.sharing, a.cal.colour.as_deref(), true);
    match crate::calendar::seen(&a.viewer, crate::calendar::Surface::App, &item) {
        Some(i) if i.detail == crate::calendar::Detail::Full => Ok(()),
        Some(_) => Err(ApiError::forbidden("you see this event below full")),
        None => Err(ApiError::not_found("event")),
    }
}

/// `PATCH /calendars/{id}/events/{event}` in a synced calendar.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn change(
    core: &Arc<Core>,
    p: &Principal,
    a: &Asker,
    id: &str,
    event: &str,
    occurrence: Option<&str>,
    scope: Scope,
    c: &Change,
) -> R {
    if a.level != crate::calendar::Level::Full {
        return Err(ApiError::forbidden("you see this calendar below full"));
    }
    occurrence_ok(event, occurrence)?;
    sees_whole(core, a, id, event).await?;
    let tz = core.home_time_zone(&a.cal.home);
    let mut args = args_of(c, &tz)?;
    if occurrence.is_some_and(|o| o != event)
        && scope == Scope::This
        && (c.icon.is_some() || c.star.is_some() || c.lists.is_some())
    {
        return Err(ApiError::invalid(
            "/lists",
            "an icon, a star and lists are the whole event's",
        ));
    }
    let marked = keep_mark(core, p, id, event, c, &a.viewer.lists).await?;
    if args.is_empty() {
        if marked {
            return Ok((StatusCode::OK, axum::Json(json!({ "id": event, "calendar": id }))).into_response());
        }
        return Err(ApiError::invalid("", "nothing to change"));
    }
    may_write(&a.cal)?;
    args.insert("event".into(), json!(event));
    if let Some(o) = occurrence {
        args.insert("occurrence".into(), json!(o));
    }
    args.insert("scope".into(), json!(scope_text(scope)));
    send(core, p, id, "change_event", args).await
}

/// An occurrence named for a synced event is one of its own, in the one
/// form ids have (`<event>~<YYYYMMDD>` or `<event>~<YYYYMMDDTHHMMSSZ>`), or
/// the event's own id: anything else is refused before the module sees it.
fn occurrence_ok(event: &str, occurrence: Option<&str>) -> Result<(), ApiError> {
    match occurrence {
        Some(o) if o != event => super::edit::occurrence_start(event, o).map(drop),
        _ => Ok(()),
    }
}

fn scope_text(s: Scope) -> &'static str {
    match s {
        Scope::This => "this",
        Scope::Following => "following",
        Scope::All => "all",
    }
}

/// `DELETE /calendars/{id}/events/{event}` in a synced calendar.
pub(crate) async fn remove(
    core: &Arc<Core>,
    p: &Principal,
    a: &Asker,
    id: &str,
    event: &str,
    occurrence: Option<&str>,
    scope: Scope,
) -> R {
    check(a)?;
    occurrence_ok(event, occurrence)?;
    sees_whole(core, a, id, event).await?;
    // A copy of a HomeSM event removed in its own calendar: the original
    // stops that copy alone.
    let copy_of = lock(&core.calendars)
        .index
        .get(&a.cal.home)
        .and_then(|h| h.first_of_event(id, event).and_then(|o| o.occurrence.copy_of));
    if let Some(uid) = copy_of {
        super::copies::stop(core, p, id, &uid).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let mut args = Map::new();
    args.insert("title".into(), json!(""));
    args.insert("event".into(), json!(event));
    if let Some(o) = occurrence {
        args.insert("occurrence".into(), json!(o));
    }
    args.insert("scope".into(), json!(scope_text(scope)));
    send(core, p, id, "remove_event", args).await
}

/// The event whole as its module keeps it: its occurrences in the window
/// and the rest of it (notes, repeat, other version).
async fn whole(core: &Arc<Core>, a: &Asker, id: &str, event: &str) -> Result<proto::CalendarPage, ApiError> {
    let mid = lock(&core.model)
        .devices
        .get(id)
        .map(|d| d.module_device.clone())
        .ok_or_else(|| ApiError::not_found("calendar"))?;
    if !core.host.is_running(&a.cal.module) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            "the calendars' module is not running",
        ));
    }
    let now = now_ms();
    let mut params =
        proto::CalendarRangeParams::new(&mid, now - 35 * DAY, now + 396 * DAY, proto::RangeMode::Items)
            .count_of(Some(1));
    params.event = Some(event.to_owned());
    let ans = core
        .host
        .call(
            &a.cal.module,
            proto::method::CALENDAR_RANGE,
            serde_json::to_value(&params).map_err(|e| ApiError::internal(e.to_string()))?,
            5_000,
        )
        .await
        .map_err(|e| {
            if e.code == proto::code::INVALID_ARGUMENTS {
                ApiError::not_found("event")
            } else {
                ApiError::module(e)
            }
        })?;
    serde_json::from_value(ans).map_err(|e| ApiError::internal(e.to_string()))
}

/// The occurrences of one event that its module keeps, whole and for nobody
/// in particular; none when it does not answer.
pub(crate) async fn occurrences(
    core: &Arc<Core>,
    module: &str,
    mid: &str,
    event: &str,
) -> Option<Vec<proto::CalendarOccurrence>> {
    if !core.host.is_running(module) {
        return None;
    }
    let now = now_ms();
    let mut params =
        proto::CalendarRangeParams::new(mid, now - 35 * DAY, now + 396 * DAY, proto::RangeMode::Items);
    params.event = Some(event.to_owned());
    let ans = core
        .host
        .call(
            module,
            proto::method::CALENDAR_RANGE,
            serde_json::to_value(&params).ok()?,
            5_000,
        )
        .await;
    match ans {
        Ok(v) => serde_json::from_value::<proto::CalendarPage>(v)
            .ok()
            .map(|p| p.items),
        // It keeps no such event.
        Err(e) if e.code == proto::code::INVALID_ARGUMENTS => Some(Vec::new()),
        Err(_) => None,
    }
}

/// `GET /calendars/{id}/events/{event}` of a synced calendar, at the
/// asker's level.
pub(crate) async fn get(core: &Arc<Core>, p: &Principal, a: &Asker, id: &str, event: &str) -> R {
    let page = whole(core, a, id, event).await?;
    let first = page
        .items
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::not_found("event"))?;
    let o = lock(&core.calendars).synced_occurrence(id, first);
    let item = crate::calendar::item_of(&o, &a.cal.sharing, a.cal.colour.as_deref(), true);
    let s = crate::calendar::seen(&a.viewer, crate::calendar::Surface::App, &item)
        .ok_or_else(|| ApiError::not_found("event"))?;
    let tz = core.home_time_zone(&a.cal.home);
    let mut v = super::api::item_json(&s, a.writes(), &tz);
    v["id"] = json!(event);
    v["uid"] = json!(s.uid.clone().unwrap_or_else(|| event.to_owned()));
    v["private"] = json!(s.private);
    v["sequence"] = json!(0);
    v["title"] = json!(s.title.clone().unwrap_or_default());
    let stamp = format_rfc3339(now_ms());
    v["created"] = json!(stamp);
    v["changed"] = json!(stamp);
    // Its place on the map: as a person found it, else its text matched
    // against the home's zones and places, never looked up by itself.
    if s.place_point.is_none()
        && let Some(text) = s.place.as_deref()
        && let Some(f) = super::places::matched(core, p, text).await
    {
        v["place_point"] = super::api::point_json(f.point);
        if let Some(z) = f.zone {
            v["place_zone"] = json!(z);
        }
        // Matched by its name, not chosen: the sheet still offers Find on the map.
        v["place_matched"] = json!(true);
    }
    if let Some(sync) = &a.cal.sync {
        v["lives_in"] = json!({ "provider": sync.account.provider, "write": match sync.account.write {
            AccountWrite::Granted => "granted", AccountWrite::NotGranted => "not_granted",
            AccountWrite::Password => "password", AccountWrite::None => "none" }, "own": sync.account.own });
    }
    if let Some(w) = page.whole {
        let full = s.detail == crate::calendar::Detail::Full;
        if let Some(r) = w.repeat {
            v["repeat"] = json!(r);
        }
        if full && let Some(n) = w.notes {
            v["notes"] = json!(n);
        }
        if !w.except.is_empty() {
            v["except"] = json!(w.except);
        }
        if full
            && a.writes()
            && let Some(other) = w.other
        {
            v["other"] = serde_json::to_value(OtherJson::of(&other)).unwrap_or(Json::Null);
        }
    }
    super::api::readers_into(core, p, &item, &mut v).await;
    super::kids::ShownIds::for_asker(core, p).await.apply(&mut v);
    Ok((StatusCode::OK, axum::Json(v)).into_response())
}

/// The other version as the API gives it.
#[derive(serde::Serialize)]
struct OtherJson {
    until: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    starts: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ends: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    all_day: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat: Option<String>,
}

impl OtherJson {
    fn of(o: &proto::OtherVersion) -> OtherJson {
        OtherJson {
            until: format_rfc3339(o.until),
            title: o.title.clone(),
            starts: o.starts.map(format_rfc3339),
            ends: o.ends.map(format_rfc3339),
            all_day: o.all_day,
            place: o.place.clone(),
            notes: o.notes.clone(),
            repeat: o.repeat.clone(),
        }
    }
}

/// `POST /calendars/{id}/events/{event}/restore`: the other version
/// written into the account as a change.
pub(crate) async fn restore(core: &Arc<Core>, p: &Principal, a: &Asker, id: &str, event: &str) -> R {
    check(a)?;
    sees_whole(core, a, id, event).await?;
    let page = whole(core, a, id, event).await?;
    let other = page
        .whole
        .and_then(|w| w.other)
        .filter(|o| o.until > now_ms())
        .ok_or_else(|| ApiError::not_found("other version"))?;
    let mut args = Map::new();
    args.insert("event".into(), json!(event));
    if let Some(t) = other.title {
        args.insert("title".into(), json!(t));
    }
    if let Some(s) = other.starts {
        args.insert("starts".into(), json!(format_rfc3339(s)));
    }
    if let Some(e) = other.ends {
        args.insert("ends".into(), json!(format_rfc3339(e)));
    }
    if let Some(d) = other.all_day {
        args.insert("all_day".into(), json!(d));
    }
    if let Some(pl) = other.place {
        args.insert("place".into(), json!(pl));
    }
    if let Some(n) = other.notes {
        args.insert("notes".into(), json!(n));
    }
    if let Some(r) = other.repeat {
        args.insert("repeat".into(), json!(r));
    }
    send(core, p, id, "change_event", args).await
}

/// Whether a calendar was asked for `what` within the last minute; marks it
/// asked now when not.
fn asked_lately(id: &str, what: &'static str, now: i64) -> Option<i64> {
    let mut g = ASKED.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(t) = map.get(&(id.to_owned(), what))
        && now - t < ASK_EVERY
    {
        return Some(ASK_EVERY - (now - t));
    }
    if map.len() >= MAX_ASKED {
        map.retain(|_, t| now - *t < ASK_EVERY);
    }
    if map.len() < MAX_ASKED {
        map.insert((id.to_owned(), what), now);
    }
    None
}

fn synced_asker(core: &Arc<Core>, p: &Principal, id: &str) -> Result<Asker, ApiError> {
    let a = super::api::may(core, p, id, Right::See)?;
    if a.cal.kept() {
        return Err(ApiError::unsupported("a calendar kept in HomeSM is not synced"));
    }
    Ok(a)
}

async fn sync_now(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    if id.starts_with("holidays:") {
        return Err(ApiError::unsupported("a holiday layer is not synced"));
    }
    let a = synced_asker(&core, &p, &id)?;
    if !core.host.is_running(&a.cal.module) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            "the calendars' module is not running",
        ));
    }
    if let Some(wait) = asked_lately(&id, "sync", now_ms()) {
        let mut e = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "Sync now at most once a minute",
        );
        e.retry_after_s = Some(wait / 1000 + 1);
        return Err(e);
    }
    let mid = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.module_device.clone())
        .unwrap_or_default();
    core.host
        .call(
            &a.cal.module,
            proto::method::DEVICE_REFRESH,
            json!({ "device": mid }),
            5_000,
        )
        .await
        .map_err(ApiError::module)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn allow_write(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> R {
    let a = synced_asker(&core, &p, &id)?;
    if !a.sets_levels() {
        return Err(ApiError::forbidden(
            "only the calendar's owner allows writing into its account",
        ));
    }
    if a.cal.sync.as_ref().map(|s| s.account.write) != Some(AccountWrite::NotGranted) {
        return Err(ApiError::conflict(
            "the account's permission to write is not waiting to be given",
        ));
    }
    let mid = lock(&core.model)
        .devices
        .get(&id)
        .map(|d| d.module_device.clone())
        .unwrap_or_default();
    let lang = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .and_then(homesm_words::asked);
    let mut params = json!({ "flow": "allow_writing", "device": mid });
    if let Some(l) = lang {
        params["language"] = json!(l);
    }
    let step = core
        .host
        .setup_call(SYNC_MODULE, proto::method::SETUP_START, params)
        .await
        .map_err(ApiError::module)?;
    if let Some(f) = step.get("flow_id").and_then(Json::as_str) {
        core.host.remember_flow(f, SYNC_MODULE, Some(&p.person));
    }
    Ok((StatusCode::OK, axum::Json(step)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchIn {
    calendars: Vec<String>,
}

async fn watch(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<WatchIn>) -> R {
    if b.calendars.is_empty() || b.calendars.len() > 20 {
        return Err(ApiError::invalid("/calendars", "1 to 20 calendars"));
    }
    let now = now_ms();
    let mut by_module: HashMap<String, Vec<String>> = HashMap::new();
    for id in &b.calendars {
        let Ok(a) = synced_asker(&core, &p, id) else {
            continue;
        };
        if asked_lately(id, "watch", now).is_some() {
            continue;
        }
        if let Some(mid) = lock(&core.model).devices.get(id).map(|d| d.module_device.clone()) {
            by_module.entry(a.cal.module.clone()).or_default().push(mid);
        }
    }
    for (module, cals) in by_module {
        if !core.host.is_running(&module) {
            continue;
        }
        let params = proto::CalendarWatchParams::new(cals, now + WATCH_FOR);
        if let Ok(v) = serde_json::to_value(&params) {
            let _ = core
                .host
                .call(&module, proto::method::CALENDAR_WATCH, v, 5_000)
                .await;
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Sends a synced calendar's `every` and `edit` to its module, with its
/// home's time zone, whose midnights the index follows
/// (`calendar.configure`): after each subscribe, when the core first holds
/// the calendar, whenever either changes, and when the home's time zone
/// does.
pub async fn configure(core: &Arc<Core>, id: &str) {
    // One lock at a time: the calendars', then the model's.
    let Some((module, every, edit, home)) =
        lock(&core.calendars).cals.get(id).filter(|x| !x.kept()).map(|x| {
            (
                x.module.clone(),
                x.every.unwrap_or(homesm_ical::calendar::EVERY.2),
                x.edit,
                x.home.clone(),
            )
        })
    else {
        return;
    };
    let zone = core.home_time_zone(&home).name;
    let Some(mid) = lock(&core.model).devices.get(id).map(|d| d.module_device.clone()) else {
        return;
    };
    if !core.host.is_running(&module) {
        return;
    }
    let params = proto::CalendarConfigureParams::new(&mid, every, edit).zone(zone);
    if let Ok(v) = serde_json::to_value(&params)
        && let Err(e) = core
            .host
            .call(&module, proto::method::CALENDAR_CONFIGURE, v, 5_000)
            .await
    {
        tracing::info!(calendar = %id, "calendar.configure: {}", e.message);
    }
}

/// The synced calendars of `homes` are configured again: their home's
/// time zone changed.
pub fn zone_changed(core: &Arc<Core>, homes: &[String]) {
    let ids: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, c)| !c.kept() && homes.contains(&c.home))
        .map(|(id, _)| id.clone())
        .collect();
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if ids.is_empty() {
        return;
    }
    let core = core.clone();
    rt.spawn(async move {
        for id in ids {
            configure(&core, &id).await;
        }
    });
}

/// Every synced calendar of a module is configured (after its subscribe).
pub async fn configure_all(core: &Arc<Core>, module: &str) {
    let ids: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, c)| c.module == module)
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        configure(core, &id).await;
    }
}

homesm_words::words! {
    /// The words of the notices to a synced calendar's owner.
    struct Words: "calendar." {
        not_saved_title,
        /// `{calendar}`
        not_saved,
        /// `{calendar}`
        sign_in_again,
    }
}

/// The people a notice about a synced calendar goes to: its owner, or for
/// a home calendar the administrators of its home.
fn owners_of(core: &Core, id: &str) -> Vec<(String, String, String)> {
    // One lock at a time: the calendars', then the model's.
    let Some((owner, home)) = lock(&core.calendars)
        .cals
        .get(id)
        .map(|x| (x.sharing.owner.person().map(str::to_owned), x.home.clone()))
    else {
        return Vec::new();
    };
    let m = lock(&core.model);
    let name = m.devices.get(id).map(|d| d.name.clone()).unwrap_or_default();
    let lang = |p: &str| m.language_of(p);
    match owner {
        Some(o) => vec![(o.clone(), lang(&o), name)],
        None => m
            .people
            .values()
            .filter(|p| {
                p.user.is_some() && crate::building::rights_in(&m, p, &home).is_some_and(|r| r.is_admin())
            })
            .map(|p| (p.id.clone(), lang(&p.id), name.clone()))
            .collect(),
    }
}

/// A synced calendar's event that the core turns into a notice: a write
/// given up (`write_failed`).
pub fn on_event(core: &Arc<Core>, device: &str, kind: &str) {
    if kind != "write_failed" {
        return;
    }
    let home = lock(&core.calendars).cals.get(device).map(|c| c.home.clone());
    let Some(home) = home else { return };
    let cause = homesm_base::Cause {
        by: homesm_base::CauseBy::Module,
        id: Some(SYNC_MODULE.to_owned()),
        parent: None,
    };
    for (person, lang, name) in owners_of(core, device) {
        let w = Words::of(&lang);
        crate::automation::notify_one(
            core,
            &home,
            &person,
            Some(w.not_saved_title),
            &w.not_saved.replace("{calendar}", &name),
            "normal",
            &[],
            &cause,
            now_ms(),
        );
    }
}

/// A synced calendar whose account refused its sign-in tells its owner
/// once, when its state becomes `sign_in_again`.
pub fn signed_out(core: &Arc<Core>, device: &str) {
    let home = lock(&core.calendars).cals.get(device).map(|c| c.home.clone());
    let Some(home) = home else { return };
    let cause = homesm_base::Cause {
        by: homesm_base::CauseBy::Module,
        id: Some(SYNC_MODULE.to_owned()),
        parent: None,
    };
    for (person, lang, name) in owners_of(core, device) {
        let title = Words::of(&lang).sign_in_again.replace("{calendar}", &name);
        crate::automation::notify_one(
            core,
            &home,
            &person,
            Some(&title),
            &title,
            "normal",
            &[],
            &cause,
            now_ms(),
        );
    }
}
