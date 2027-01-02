//! The calendar events messages link ([`super::things`]), as they are now.
//! A message holds only an event's ids; its title and times are the
//! calendar's (`home.db`, or a synced calendar's module), which an answer
//! made under the model's lock cannot read. So what an answer links is read
//! just before it is made ([`ready`]) and held here, whole and for nobody
//! in particular: who sees what of it is judged at each reading, by the
//! rights and levels as they are then ([`seen`]). A change in a calendar
//! drops what is held of it at once ([`changed`]). An event that is not
//! held is seen by nobody; a change of a message that links one is told as a
//! number, and each connection reads it itself (`live.rs`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use homesm_base::time::now_ms;
use serde_json::Value as Json;

use crate::calendar::{Detail, Occurrence, Surface, Viewer};
use crate::calendars::{self, edit};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

use super::things::{self, Thing};

/// The events held at once in the installation: more than one answer's
/// messages can link. The one read longest ago goes first.
pub const MAX: usize = 1_500;
/// The events of synced calendars outside their home's index that are asked
/// of their module for one answer, and how long that may take.
const ASKED: usize = 20;
const ASK: Duration = Duration::from_millis(1_500);
/// How long such an event is held: its module tells no change of it.
const HELD_MS: i64 = 60_000;
const DAY: i64 = 86_400_000;

/// One event a message links: as `TimeItem` names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Event {
    /// The calendar, a device (`d_…`).
    pub calendar: String,
    pub id: String,
    /// The occurrence of a series; none: the event, a series by its first.
    pub occurrence: Option<String>,
}

/// An event as it is now and whether its calendar is a synced one; none:
/// there is none.
type Is = Option<Arc<(Occurrence, bool)>>;

#[derive(Debug)]
struct Held {
    /// Counts the readings, by which the oldest is told.
    turn: u64,
    /// When it is read again although nothing was told of it.
    until: i64,
    /// None: there is no such event, or no such occurrence of it.
    is: Is,
}

/// The events held (`Chat::events`).
#[derive(Debug, Default)]
pub struct Events {
    held: BTreeMap<Event, Held>,
    turn: u64,
    /// Counts the changes told: what was read while one came is read again
    /// the next time.
    moved: u64,
}

impl Events {
    /// Every event held loses its title.
    #[cfg(test)]
    pub(super) fn untitle(&mut self) {
        for h in self.held.values_mut() {
            if let Some(x) = h.is.as_mut().map(Arc::make_mut) {
                x.0.occurrence.title = None;
            }
        }
    }

    fn put(&mut self, e: Event, until: i64, is: Is) {
        self.turn = self.turn.wrapping_add(1);
        let turn = self.turn;
        self.held.insert(e, Held { turn, until, is });
        while self.held.len() > MAX {
            let Some(oldest) = self
                .held
                .iter()
                .min_by_key(|(_, h)| h.turn)
                .map(|(e, _)| e.clone())
            else {
                break;
            };
            self.held.remove(&oldest);
        }
    }
}

/// What a reader who sees an event is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// Empty: it has none.
    pub title: String,
    /// `starts`, `ends` and `all_day`, as in `TimeItem`.
    pub times: [(&'static str, Json); 3],
}

/// An event as a person sees it in a home now: none for one they do not see
/// at `titles` or above, for one that is gone, and for one not held.
pub fn seen(m: &Model, home: &str, person: &str, e: &Event) -> Option<Seen> {
    let rights = crate::building::rights_in(m, m.people.get(person)?, home)?;
    m.devices.get(&e.calendar).filter(|d| d.home == home)?;
    if m.right_of(Some(person), &rights, &e.calendar) < Right::See {
        return None;
    }
    let sharing = m.calendars.get(&e.calendar)?;
    let (o, synced) = &**m.chat.events.held.get(e)?.is.as_ref()?;
    let item = crate::calendar::item_of(o, sharing, None, *synced);
    let item = crate::calendar::seen(&Viewer::of(m, home, person), Surface::App, &item)?;
    if item.detail == Detail::Busy {
        return None;
    }
    let mut v = calendars::api::item_json(&item, false, m.tz_of(home));
    Some(Seen {
        title: item.title.unwrap_or_default(),
        times: ["starts", "ends", "all_day"].map(|k| (k, v[k].take())),
    })
}

/// Whether some event these messages link is not held, so that what an
/// answer says of it now would be wrong.
pub fn missing<'a>(m: &Model, parts: impl Iterator<Item = &'a Json>) -> bool {
    linked(parts).iter().any(|e| !m.chat.events.held.contains_key(e))
}

/// The events some messages' stored parts link.
fn linked<'a>(parts: impl Iterator<Item = &'a Json>) -> BTreeSet<Event> {
    parts
        .flat_map(things::all_of)
        .filter_map(|t| match t {
            Thing::Event(e) => Some(e),
            _ => None,
        })
        .collect()
}

/// Reads the events these messages link that are not held, so that the
/// answer made of the messages next can name them.
pub async fn ready<'a>(core: &Arc<Core>, home: &str, parts: impl Iterator<Item = &'a Json>) {
    let all = linked(parts);
    if !all.is_empty() {
        read(core, home, all).await;
    }
}

/// [`ready`], for the things a message is about to link.
pub async fn ready_for(core: &Arc<Core>, home: &str, things: &BTreeSet<Thing>) {
    let all: BTreeSet<Event> = things
        .iter()
        .filter_map(|t| match t {
            Thing::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect();
    if !all.is_empty() {
        read(core, home, all).await;
    }
}

async fn read(core: &Arc<Core>, home: &str, mut wanted: BTreeSet<Event>) {
    let now = now_ms();
    let moved = {
        let m = lock(&core.model);
        let held = &m.chat.events.held;
        wanted.retain(|e| held.get(e).is_none_or(|h| h.until <= now));
        m.chat.events.moved
    };
    if wanted.is_empty() {
        return;
    }
    // Each calendar's kind; one of another home has nothing here.
    let mut kept: Vec<Event> = Vec::new();
    let mut synced: Vec<(Event, String)> = Vec::new();
    let mut found: Vec<(Event, i64, Is)> = Vec::new();
    {
        let c = lock(&core.calendars);
        for e in wanted {
            match c.cals.get(&e.calendar).filter(|x| x.home == home) {
                Some(x) if x.kept() => kept.push(e),
                Some(x) => match c.index.get(home).and_then(|h| in_index(h, &e)) {
                    Some(o) => found.push((e, i64::MAX, Some(Arc::new((o, true))))),
                    None => synced.push((e, x.module.clone())),
                },
                // Not adopted yet, or gone: asked for again the next time.
                None => found.push((e, now, None)),
            }
        }
    }
    if !kept.is_empty() {
        found.extend(
            of_home(core, home, kept)
                .await
                .into_iter()
                .map(|(e, o)| (e, i64::MAX, o.map(|o| Arc::new((o, false))))),
        );
    }
    // What the module does not answer in time stays unknown.
    let until = tokio::time::Instant::now() + ASK;
    for (e, module) in synced.into_iter().take(ASKED) {
        match tokio::time::timeout_at(until, of_module(core, &module, &e)).await {
            Ok(Some(o)) => found.push((e, now + HELD_MS, o.map(|o| Arc::new((o, true))))),
            Ok(None) => {}
            Err(_) => break,
        }
    }
    let mut m = lock(&core.model);
    let held = &mut m.chat.events;
    let same = held.moved == moved;
    for (e, until, is) in found {
        held.put(e, if same { until } else { now }, is);
    }
}

fn is_it(e: &Event, o: &homesm_protocol::calendar::CalendarOccurrence) -> bool {
    o.event == e.id && e.occurrence.as_ref().is_none_or(|x| *x == o.occurrence)
}

fn in_index(h: &crate::calendar::HomeHorizon, e: &Event) -> Option<Occurrence> {
    if e.occurrence.is_none() {
        // The first one of a series may be before what the index holds.
        return h
            .first_of_event(&e.calendar, &e.id)
            .filter(|o| !o.occurrence.repeats);
    }
    h.of_calendar(&e.calendar).find(|o| is_it(e, &o.occurrence))
}

/// Events of calendars kept in HomeSM, from `home.db`.
async fn of_home(core: &Arc<Core>, home: &str, list: Vec<Event>) -> Vec<(Event, Option<Occurrence>)> {
    let rows = core
        .db
        .call(move |dbs| {
            list.into_iter()
                .map(|e| calendars::store::one(&dbs.home, &e.calendar, &e.id).map(|r| (e, r)))
                .collect::<Result<Vec<_>, String>>()
        })
        .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("chat: the events messages link were not read: {e}");
            return Vec::new();
        }
    };
    let tz = core.home_time_zone(home);
    rows.into_iter()
        .map(|(e, row)| {
            let o = row.and_then(|row| {
                let mut start = row.event.start;
                if let Some(x) = &e.occurrence
                    && row.event.repeat.is_some()
                {
                    let of = edit::occurrence_start(&e.id, x).ok()?;
                    start = row
                        .event
                        .overrides
                        .iter()
                        .find(|o| o.of == of)
                        .map_or(of, |o| o.start);
                }
                let from = start.instant(&tz) - 2 * DAY;
                let to = from + if e.occurrence.is_some() { 4 } else { 400 } * DAY;
                let skips = calendars::Skips::of(core, home, from, to);
                let (list, _) = calendars::expand_rows(&[row], &[], &tz, &skips, from, to);
                list.into_iter().find(|o| is_it(&e, &o.occurrence))
            });
            (e, o)
        })
        .collect()
}

/// An event of a synced calendar, as its module keeps it; none when the
/// module does not answer.
async fn of_module(core: &Arc<Core>, module: &str, e: &Event) -> Option<Option<Occurrence>> {
    let mid = lock(&core.model)
        .devices
        .get(&e.calendar)
        .map(|d| d.module_device.clone())?;
    let list = calendars::synced::occurrences(core, module, &mid, &e.id).await?;
    let c = lock(&core.calendars);
    Some(
        list.into_iter()
            .find(|o| is_it(e, o))
            .map(|o| c.synced_occurrence(&e.calendar, o)),
    )
}

/// A calendar's events changed, or the calendar went: what is held of it is
/// dropped, and read again for the next answer.
pub fn changed(core: &Arc<Core>, calendar: &str) {
    let (home, dropped) = {
        let mut m = lock(&core.model);
        let home = m.devices.get(calendar).map(|d| d.home.clone());
        let held = &mut m.chat.events;
        held.moved = held.moved.wrapping_add(1);
        let dropped: BTreeSet<Event> = held
            .held
            .keys()
            .filter(|e| e.calendar == calendar)
            .cloned()
            .collect();
        held.held.retain(|e, _| e.calendar != calendar);
        (home, dropped)
    };
    if let Some(home) = home
        && !dropped.is_empty()
        && let Ok(rt) = tokio::runtime::Handle::try_current()
    {
        let core = core.clone();
        rt.spawn(async move { read(&core, &home, dropped).await });
    }
}
