//! "Also in": a HomeSM event's copies in synced calendars, kept in step
//! (docs/contracts/api.md, "Synced calendars"). The event kept in HomeSM is
//! the original; each calendar in its `copies` holds a copy that its module
//! (`calsync`) made with `copy_of` and knows from its own record.
//!
//! - **Out.** After every change of an original the core sends each copy
//!   calendar what changed of it: `add_event` for a calendar new in its
//!   copies, `change_event` with every field it takes for one that stays,
//!   `remove_event` for one taken out or when the original goes; each with
//!   `copy_of` and the original's `private`, so a copy of a private event
//!   keeps the mark. They go as the core's own ([`Sender::Copies`]), with the
//!   rights the person had when they chose the calendars.
//! - **In.** A copy's occurrences arrive with the calendar's
//!   `calendar.horizon`. One that differs from its original (its title,
//!   times, place, status or busy) was changed in the account: the core
//!   applies the change to the original, which fires the original's
//!   `changed` and goes on to the other copies; a copy fires nothing of its
//!   own. A copy still showing what the core sent before its last change
//!   (the module has not taken the newer one yet) is not a change. The copy
//!   of an event in a `trusted` calendar is one way: what differs is written
//!   over with the original again, never taken back. A full set (after the
//!   module starts, after a full read) is never taken as a change: copies
//!   that differ get the original again.
//! - A repeating event's copy is compared by its title, place, status and
//!   busy; a change of a series' times in a copy is not taken back.
//!
//! Limits: what was sent is remembered for [`MAX_SENT`] changes a copy and
//! [`MAX_HELD`] copies in all, in memory.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use homesm_base::time::format_rfc3339;
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use homesm_ical::kept::When;
use rusqlite::params;
use serde_json::{Map, Value as Json, json};

use super::edit::{self, Change, Scope, Writer};
use super::store::{self, Row};
use crate::api::{ApiError, Principal};
use crate::calendar::Occurrence;
use crate::commands::{Sender, Who};
use crate::core::{Core, lock};
use crate::model::Right;

/// States of an original remembered as sent to one copy.
pub const MAX_SENT: usize = 4;
/// Copies whose sent states are remembered.
pub const MAX_HELD: usize = 2_000;
/// How long a copy's write waits for its module's first answer.
const COPY_TIMEOUT_MS: u64 = 10_000;

/// What was sent to each copy, by (copy calendar, original's UID): the
/// fingerprints of the original's last states, the newest last.
static SENT: Mutex<Option<SentStates>> = Mutex::new(None);

/// The fingerprints sent to each copy, by (copy calendar, original's UID).
type SentStates = HashMap<(String, String), VecDeque<u64>>;

fn remember(copy: &str, uid: &str, fp: u64) {
    let Ok(mut g) = SENT.lock() else { return };
    let map = g.get_or_insert_with(HashMap::new);
    let key = (copy.to_owned(), uid.to_owned());
    if !map.contains_key(&key) && map.len() >= MAX_HELD {
        // The table is full: an arbitrary other copy's states go.
        if let Some(k) = map.keys().next().cloned() {
            map.remove(&k);
        }
    }
    let q = map.entry(key).or_default();
    if q.back() != Some(&fp) {
        q.push_back(fp);
    }
    while q.len() > MAX_SENT {
        q.pop_front();
    }
}

fn sent_before(copy: &str, uid: &str, fp: u64) -> bool {
    SENT.lock()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .and_then(|m| m.get(&(copy.to_owned(), uid.to_owned())).map(|q| q.contains(&fp)))
        })
        .unwrap_or(false)
}

/// What a copy is compared by: the title, place, status and busy, and for
/// a single event its times (days for whole days).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Shape {
    title: String,
    place: String,
    status: String,
    busy: bool,
    times: Option<(i64, i64, bool)>,
}

impl Shape {
    fn fp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }

    fn of_row(r: &Row, home: &TimeZone) -> Shape {
        let e = &r.event;
        let times = e.repeat.is_none().then(|| {
            let ez = super::zone_of(e, home, &mut HashMap::new());
            match (e.start, e.end) {
                (When::Day(a), When::Day(b)) => (a, b, true),
                (s, en) => (s.instant(&ez), en.instant(&ez), false),
            }
        });
        Shape {
            title: e.title.trim().to_owned(),
            place: e.place.clone().unwrap_or_default().trim().to_owned(),
            status: e.status.clone().unwrap_or_else(|| "confirmed".into()),
            busy: e.busy,
            times,
        }
    }

    fn of_copy(o: &Occurrence, single: bool, home: &TimeZone) -> Shape {
        let c = &o.occurrence;
        let times = single.then(|| {
            if c.all_day {
                let z = c
                    .zone
                    .as_deref()
                    .and_then(TimeZone::named)
                    .unwrap_or_else(|| home.clone());
                (z.local_day(c.starts), z.local_day(c.ends), true)
            } else {
                (c.starts, c.ends, false)
            }
        });
        Shape {
            title: c.title.clone().unwrap_or_default().trim().to_owned(),
            place: c.place.clone().unwrap_or_default().trim().to_owned(),
            status: c.status.clone().unwrap_or_else(|| "confirmed".into()),
            busy: c.busy.unwrap_or(true),
            times,
        }
    }
}

/// Whether the asker may keep copies in the calendars of `list` new beside
/// `had`: each a synced calendar of the home they may add to at `full`,
/// whose account allows writing.
pub fn may_copy(core: &Arc<Core>, p: &Principal, list: &[String], had: &[String]) -> Result<(), ApiError> {
    for (i, c) in list.iter().enumerate() {
        if had.contains(c) {
            continue;
        }
        let field = format!("/also_in/{i}");
        let a = super::api::may(core, p, c, Right::Control).map_err(|e| at(e, &field))?;
        if a.cal.kept() {
            return Err(ApiError::invalid(field, "a synced calendar of this home"));
        }
        if a.level != crate::calendar::Level::Full {
            return Err(at(
                ApiError::forbidden("you see that calendar below full"),
                &field,
            ));
        }
        super::synced::may_write(&a.cal).map_err(|e| at(e, &field))?;
    }
    Ok(())
}

/// An error about one of the calendars named.
fn at(mut e: ApiError, field: &str) -> ApiError {
    e.field = Some(field.to_owned());
    e
}

/// The capability's arguments that make a copy what its original is.
fn args_of(r: &Row, home: &TimeZone) -> Map<String, Json> {
    let e = &r.event;
    let ez = super::zone_of(e, home, &mut HashMap::new());
    let at = |w: When| format_rfc3339(w.instant(&ez));
    let mut a = Map::new();
    a.insert("title".into(), json!(e.title));
    a.insert("all_day".into(), json!(matches!(e.start, When::Day(_))));
    a.insert("starts".into(), json!(at(e.start)));
    a.insert("ends".into(), json!(at(e.end)));
    a.insert("zone".into(), json!(ez.name));
    a.insert("place".into(), json!(e.place.clone().unwrap_or_default()));
    a.insert("notes".into(), json!(e.notes.clone().unwrap_or_default()));
    a.insert("tags".into(), json!(e.tags.join(",")));
    a.insert(
        "reminders".into(),
        json!(
            e.reminders
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    );
    a.insert("repeat".into(), json!(e.repeat.clone().unwrap_or_default()));
    if e.repeat.is_some() {
        a.insert(
            "except".into(),
            json!(e.except.iter().map(|w| at(*w)).collect::<Vec<_>>().join(",")),
        );
    }
    a.insert(
        "status".into(),
        json!(e.status.clone().unwrap_or_else(|| "confirmed".into())),
    );
    a.insert("busy".into(), json!(e.busy));
    a.insert("private".into(), json!(e.private));
    a.insert("copy_of".into(), json!(e.uid));
    a
}

/// Who writes into a copy calendar: the core, as its owner for a personal
/// one, with every right of the home.
fn sender(core: &Core, copy: &str, home: &str) -> Who {
    let owner = lock(&core.calendars)
        .cals
        .get(copy)
        .and_then(|c| c.sharing.owner.person().map(str::to_owned));
    let mut w = Who::home(home);
    w.person = owner;
    w
}

fn cause_of(r: &Row) -> Cause {
    r.origin.clone().unwrap_or(Cause {
        by: CauseBy::System,
        id: Some("calendar_copies".into()),
        parent: None,
    })
}

async fn write(
    core: &Arc<Core>,
    home: &str,
    copy: &str,
    command: &str,
    args: Map<String, Json>,
    cause: Cause,
) {
    let who = sender(core, copy, home);
    let r = crate::commands::command_as(
        core,
        &who,
        copy,
        super::PART,
        super::CAP,
        command,
        &args,
        COPY_TIMEOUT_MS,
        cause,
        None,
        Sender::Copies,
    )
    .await;
    if let Err(e) = r {
        tracing::info!(calendar = %copy, "a copy's {command} was not taken: {}", e.message);
    }
}

/// After a change of an event kept in HomeSM (`before` it, `after` it; none
/// when it was added or removed): its copies follow, in the background.
pub fn after(core: &Arc<Core>, id: &str, before: Option<&Row>, after: Option<&Row>) {
    let had: Vec<String> = before.map(|r| r.copies.clone()).unwrap_or_default();
    let has: Vec<String> = after.map(|r| r.copies.clone()).unwrap_or_default();
    if had.is_empty() && has.is_empty() {
        return;
    }
    let Some(home) = lock(&core.calendars).cals.get(id).map(|c| c.home.clone()) else {
        return;
    };
    let (core, before, after) = (core.clone(), before.cloned(), after.cloned());
    tokio::spawn(async move {
        let tz = core.home_time_zone(&home);
        for c in &had {
            if !has.contains(c)
                && let Some(b) = &before
            {
                let mut a = Map::new();
                a.insert("title".into(), json!(""));
                a.insert("copy_of".into(), json!(b.event.uid));
                write(&core, &home, c, "remove_event", a, cause_of(b)).await;
            }
        }
        let Some(r) = after else { return };
        let fp = Shape::of_row(&r, &tz).fp();
        let same = before
            .as_ref()
            .is_some_and(|b| args_of(b, &tz) == args_of(&r, &tz));
        for c in &has {
            if had.contains(c) && same {
                continue;
            }
            remember(c, &r.event.uid, fp);
            let command = if had.contains(c) {
                "change_event"
            } else {
                "add_event"
            };
            write(&core, &home, c, command, args_of(&r, &tz), cause_of(&r)).await;
        }
    });
}

/// The original of a copy: the event kept in HomeSM of this home with that
/// UID that has a copy in `copy`, and its calendar.
async fn original(core: &Arc<Core>, home: &str, copy: &str, uid: &str) -> Option<(String, Row)> {
    let kept: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, c)| c.kept() && c.home == home)
        .map(|(id, _)| id.clone())
        .collect();
    let uid2 = uid.to_owned();
    let found: Vec<String> = core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT calendar FROM calendar_event WHERE id = ?1")
                .map_err(|e| e.to_string())?;
            let v = st
                .query_map(params![uid2], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(v)
        })
        .await
        .ok()?;
    for cal in found.into_iter().filter(|c| kept.contains(c)) {
        let (c2, u2) = (cal.clone(), uid.to_owned());
        let row = core
            .db
            .call(move |dbs| store::one(&dbs.home, &c2, &u2))
            .await
            .ok()
            .flatten();
        if let Some(r) = row.filter(|r| r.copies.iter().any(|x| x == copy)) {
            return Some((cal, r));
        }
    }
    None
}

/// A copy calendar's occurrences as its module sent them: each copy that
/// differs from its original is a change made in the account, taken back
/// into the original (or, for a trusted calendar's event, written over);
/// `full` sets are only put right.
pub fn on_horizon(core: &Arc<Core>, copy: &str, list: &[Occurrence], full: bool) {
    let copies: Vec<Occurrence> = list
        .iter()
        .filter(|o| o.occurrence.copy_of.is_some())
        .cloned()
        .collect();
    if copies.is_empty() {
        return;
    }
    let Some(home) = lock(&core.calendars).cals.get(copy).map(|c| c.home.clone()) else {
        return;
    };
    let (core, copy) = (core.clone(), copy.to_owned());
    tokio::spawn(async move {
        let tz = core.home_time_zone(&home);
        let mut done: Vec<String> = Vec::new();
        for o in copies {
            let Some(uid) = o.occurrence.copy_of.clone() else {
                continue;
            };
            if done.contains(&uid) {
                continue;
            }
            let Some((cal, r)) = original(&core, &home, &copy, &uid).await else {
                done.push(uid.clone());
                continue;
            };
            let single = r.event.repeat.is_none();
            if !single && o.occurrence.changed {
                // One occurrence changed on its own in the account ("this
                // event only"): never a change of the whole series. The
                // series' fields are read from an occurrence not changed.
                continue;
            }
            done.push(uid.clone());
            let theirs = Shape::of_copy(&o, single, &tz);
            let ours = Shape::of_row(&r, &tz);
            if theirs == ours || (!full && sent_before(&copy, &uid, theirs.fp())) {
                continue;
            }
            let trusted = lock(&core.calendars)
                .cals
                .get(&cal)
                .is_some_and(|c| c.sharing.trusted);
            if full || trusted {
                // Put right: the original written over the copy again.
                remember(&copy, &uid, ours.fp());
                write(
                    &core,
                    &home,
                    &copy,
                    "change_event",
                    args_of(&r, &tz),
                    cause_of(&r),
                )
                .await;
                continue;
            }
            take_back(&core, &cal, &r, &theirs, &tz).await;
        }
    });
}

/// A change found in a copy applied to its original: what differs, by
/// nobody known (a person in the account), which goes on to the other
/// copies.
async fn take_back(core: &Arc<Core>, cal: &str, r: &Row, theirs: &Shape, tz: &TimeZone) {
    let ours = Shape::of_row(r, tz);
    let mut c = Change::default();
    if theirs.title != ours.title && !theirs.title.is_empty() {
        c.title = Some(theirs.title.clone());
    }
    if theirs.place != ours.place {
        c.place = Some((!theirs.place.is_empty()).then(|| theirs.place.clone()));
    }
    if theirs.status != ours.status {
        c.status = Some(theirs.status.clone());
    }
    if theirs.busy != ours.busy {
        c.busy = Some(theirs.busy);
    }
    if let (Some((a, b, day)), Some(o)) = (theirs.times, ours.times)
        && (a, b) != (o.0, o.1)
    {
        if day {
            c.starts = Some(store::date_text(a));
            // The API's end of whole days is the last day.
            c.ends = Some(store::date_text((b - 1).max(a)));
            c.all_day = Some(true);
        } else {
            c.starts = Some(format_rfc3339(a));
            c.ends = Some(format_rfc3339(b.max(a)));
        }
    }
    let w = Writer {
        person: None,
        cause: None,
    };
    match edit::change(core, cal, &r.event.uid, None, Scope::All, &c, &w).await {
        Ok(_) => {
            tracing::info!(calendar = %cal, event = %r.event.uid, "a change made in a copy was taken back into its original");
        }
        Err(e) => {
            tracing::info!(calendar = %cal, "a change made in a copy was not taken back: {}", e.message)
        }
    }
}

/// A copy removed through HomeSM, from its own calendar: the original
/// stops that copy alone.
pub async fn stop(core: &Arc<Core>, p: &Principal, copy: &str, uid: &str) -> Result<(), ApiError> {
    let home = lock(&core.calendars)
        .cals
        .get(copy)
        .map(|c| c.home.clone())
        .ok_or_else(|| ApiError::not_found("calendar"))?;
    let (cal, r) = original(core, &home, copy, uid)
        .await
        .ok_or_else(|| ApiError::not_found("event"))?;
    let c = Change {
        also_in: Some(r.copies.iter().filter(|x| *x != copy).cloned().collect()),
        ..Change::default()
    };
    let w = Writer {
        person: Some(p.person.clone()),
        cause: Some(p.cause()),
    };
    edit::change(core, &cal, uid, None, Scope::All, &c, &w)
        .await
        .map(|_| ())
}
