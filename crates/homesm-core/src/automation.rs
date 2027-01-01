//! The automation host: holds the rule engines (`homesm-rules`), one per
//! home, feeds each what happens in its home, carries out what they ask
//! for through the one command path, and stores their documents in
//! `home.db`.
//!
//! Each home's documents run in an engine of their own (architecture.md,
//! A3), with ids of their own and a view of the home that holds only that
//! home's devices and places: a rule never finds another home's device. An
//! engine is made when its home's first document is; a home without
//! documents has none and costs nothing.
//!
//! Lock order: the engines (`Core::auto`) before the model, the model before
//! history. Outputs are taken from an engine and carried out after every
//! lock is released.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Outcome, Quality};
use homesm_rules::{self as rules, DocKind, Engine, Home, MarkKind, MessageKey, Output, RunPerson};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal};
use crate::commands::{self, Who};
use crate::core::{Core, NotificationRec, lock};
use crate::db::Dbs;
use crate::events::Topic;
use crate::model::{FIRST_HOME, Model, Right, ValueKey, ValueNames};

pub mod calendar;
pub(crate) mod next;

/// Commands from rules waiting for their outcome (core op → home and engine op).
const MAX_PENDING_OPS: usize = 4096;
/// Notifications waiting for an answer (core id → home and engine id). More
/// than are kept to be answered, so that a full map has some to let go of
/// ([`open_notes`]).
const MAX_OPEN_NOTES: usize = 1024;
const _: () = assert!(MAX_OPEN_NOTES > crate::core::MAX_NOTIFICATIONS);
/// The causes kept of values whose last change had a person behind it
/// ([`Causes`]): more than the commands of the 256 runs the engine keeps
/// after they ended would leave there.
pub const MAX_CAUSES: usize = 1024;
/// The values whose cause was let go to keep [`MAX_CAUSES`], kept as a hash
/// of the value and when it changed (16 bytes each), so that a `for` that
/// counts again on one judges as from a person with no right: as many again.
pub const MAX_LET_GO: usize = 1024;
/// What a notification's body keeps of the engine's notification it was
/// made for, so that an answer after a restart reaches the run that waits
/// for it; never in the API's answer.
pub const ENGINE_NOTE: &str = "rule_note";
/// What a notification's body keeps when a run waits for its answer, so that
/// a start closes the ones whose wait is gone; never in the API's answer.
pub const RULE_WAITS: &str = "rule_waits";
/// Rules, routines, scenes and recipes of every home together. Each home's
/// engine has the same limit of its own (`rules::Limits::documents`).
pub const MAX_DOCUMENTS: usize = 1000;

/// When each document was last saved and by whom, by home, type and id: at
/// most the documents of every home ([`MAX_DOCUMENTS`]).
pub(crate) type Savers = HashMap<(String, DocKind, String), (i64, Option<String>)>;

pub struct Automation {
    /// Each home's engine, by home.
    engines: BTreeMap<String, Engine>,
    /// When each document was last saved and by whom, by home, type and id.
    pub(crate) changed: Savers,
    ops: HashMap<String, (String, String)>,
    notes: HashMap<String, (String, String)>,
    /// Confirmations an arriving person is asked for (notification → the
    /// command waiting for it).
    confirms: HashMap<String, tokio::sync::oneshot::Sender<String>>,
    /// The commands automations gave lately, and their fights (health.rs).
    pub(crate) fights: crate::health::Fights,
    /// Where calendar triggers' fired marks are written (`state.db`).
    marks: Option<Arc<calendar::MarksStore>>,
    /// Held across a change of a home's skips and its write, so that the
    /// copies reach the disk in the order the changes were made.
    pub(crate) skip_writes: Arc<tokio::sync::Mutex<()>>,
    /// How far the copies of each home's kept runs have come.
    run_copies: HashMap<String, RunCopies>,
    /// The coming runs as askers read them lately (automation/next.rs).
    pub(crate) plans: next::Plans,
    /// The questions about the homes' holiday from a calendar, as `home.db`
    /// keeps them, and the timer of the next one asked once more
    /// (calendar_rules.rs).
    pub(crate) holiday: crate::calendar_rules::HolidayQuestions,
    /// Each home's timer of its next event reminder (calendar_rules.rs).
    pub(crate) reminders: BTreeMap<String, (i64, tokio::task::AbortHandle)>,
    /// Each home's reminders are dealt with up to this instant: the next
    /// plan starts there (calendar_rules.rs).
    pub(crate) reminders_sent: BTreeMap<String, i64>,
    /// The causes of values whose last change had a person behind it
    /// (`Home::value_cause`).
    causes: Causes,
}

/// The cause of each value whose last change had a person behind it (its
/// run's id with [`rules::PERSON_CAUSE_MARK`]), and when its data changed: a
/// `for` that counts again after a restart reads it, so that the rule it
/// starts finds that person, or judges as from one with no right when the
/// run is gone (docs/contracts/rules.md, "A run's person is never lost").
/// Kept with the runs across a restart; at most [`MAX_CAUSES`], the oldest
/// giving way. A cause let go is still known to have had a person behind
/// it, never read as nobody's: the value's hash is kept in `let_go`, and
/// beyond that `floor` is the newest change any value let go from it had.
#[derive(Debug, Default)]
pub(crate) struct Causes {
    by: HashMap<ValueKey, (Cause, i64)>,
    /// Values whose cause was let go, as [`value_hash`] and when the data
    /// changed: at most [`MAX_LET_GO`], the oldest giving way to `floor`.
    let_go: VecDeque<(u64, i64)>,
    /// A value whose data changed at or before this may have had its cause
    /// let go; 0 while none was.
    floor: i64,
}

/// A value's hash for [`Causes::let_go`]: FNV-1a over its four names, the
/// same in every build, so that it reads the same after an update.
fn value_hash(k: &ValueNames) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [&k.0, &k.1, &k.2, &k.3] {
        for b in part.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

impl Causes {
    /// A value changed, its data at `since`: its cause is kept when a person
    /// stood behind it, else what was kept for it goes. Answers whether a
    /// person's cause was kept, which is then written at once
    /// ([`values_changed`]).
    fn note(&mut self, key: &ValueKey, cause: Option<&Cause>, since: i64) -> bool {
        let behind = cause.filter(|c| c.parent.as_deref().is_some_and(rules::cause_has_person));
        let Some(c) = behind else {
            self.by.remove(key);
            return false;
        };
        if !self.by.contains_key(key)
            && self.by.len() >= MAX_CAUSES
            && let Some(oldest) = self
                .by
                .iter()
                .min_by_key(|(_, (_, t))| *t)
                .map(|(k, _)| k.clone())
            && let Some((_, at)) = self.by.remove(&oldest)
        {
            self.let_go.push_back((value_hash(&oldest), at));
            while self.let_go.len() > MAX_LET_GO {
                if let Some((_, t)) = self.let_go.pop_front() {
                    self.floor = self.floor.max(t);
                }
            }
        }
        self.by.insert(key.clone(), (c.clone(), since));
        true
    }
    fn get(&self, key: &ValueNames) -> Option<Cause> {
        self.by.get(key).map(|(c, _)| c.clone())
    }
    /// The cause of a value's last change, whose data changed at `since`:
    /// the one kept; for one let go, a person with no right
    /// (`rules::lost_cause`), since a person stood behind it; else none.
    fn cause_of(&self, key: &ValueNames, since: Option<i64>) -> Option<Cause> {
        if let Some(c) = self.get(key) {
            return Some(c);
        }
        let h = value_hash(key);
        let let_go = self
            .let_go
            .iter()
            .any(|(x, at)| *x == h && since.is_none_or(|s| s <= *at));
        let below = since.is_some_and(|s| s <= self.floor);
        (let_go || below).then(rules::lost_cause)
    }
    /// As `state.db` keeps them.
    fn json(&self) -> Json {
        let kept: Vec<Json> = self
            .by
            .iter()
            .map(|(k, (cause, at))| json!([k.0, k.1, k.2, k.3, cause, at]))
            .collect();
        let let_go: Vec<Json> = self.let_go.iter().map(|(h, at)| json!([h, at])).collect();
        json!({ "kept": kept, "let_go": let_go, "floor": self.floor })
    }
    fn read(j: &Json) -> Causes {
        let mut out = Causes {
            by: HashMap::new(),
            let_go: j
                .get("let_go")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .take(MAX_LET_GO)
                .filter_map(|x| Some((x.get(0)?.as_u64()?, x.get(1)?.as_i64()?)))
                .collect(),
            floor: j.get("floor").and_then(Json::as_i64).unwrap_or(0),
        };
        let kept = j.get("kept").unwrap_or(j);
        for x in kept.as_array().into_iter().flatten().take(MAX_CAUSES) {
            let s = |i: usize| x.get(i).and_then(Json::as_str).map(str::to_owned);
            let (Some(d), Some(p), Some(c), Some(v)) = (s(0), s(1), s(2), s(3)) else {
                continue;
            };
            let Some(cause) = x
                .get(4)
                .and_then(|c| serde_json::from_value::<Cause>(c.clone()).ok())
            else {
                continue;
            };
            let at = x.get(5).and_then(Json::as_i64).unwrap_or(0);
            out.by.insert((d, p, c, v).into(), (cause, at));
        }
        out
    }
}

impl Automation {
    pub fn new() -> Automation {
        Automation {
            engines: BTreeMap::new(),
            changed: HashMap::new(),
            ops: HashMap::new(),
            notes: HashMap::new(),
            confirms: HashMap::new(),
            fights: crate::health::Fights::default(),
            causes: Causes::default(),
            marks: None,
            skip_writes: Arc::default(),
            run_copies: HashMap::new(),
            plans: next::Plans::default(),
            holiday: crate::calendar_rules::HolidayQuestions::default(),
            reminders: BTreeMap::new(),
            reminders_sent: BTreeMap::new(),
        }
    }
    /// A home's engine, made when first needed, with the fired marks of its
    /// calendar triggers; the program borrows the engines apart from the
    /// documents' savers ([`engine_in`]).
    #[cfg(test)]
    pub(crate) fn engine_mut(&mut self, home: &str) -> &mut Engine {
        engine_in(&mut self.engines, self.marks.as_ref(), home)
    }
    /// A home's engine, when it has one.
    pub(crate) fn engine(&self, home: &str) -> Option<&Engine> {
        self.engines.get(home)
    }
    /// The homes that have an engine.
    fn homes(&self) -> Vec<String> {
        self.engines.keys().cloned().collect()
    }
    /// The homes that have an engine, for the core's other parts.
    pub(crate) fn homes_with_engines(&self) -> Vec<String> {
        self.homes()
    }
    /// A home's document.
    pub(crate) fn get(&self, home: &str, kind: DocKind, id: &str) -> Option<&rules::Document> {
        self.engine(home)?.get(kind, id)
    }
    /// Documents of one home, or of every home.
    fn count(&self, home: Option<&str>) -> usize {
        let kinds = [DocKind::Rule, DocKind::Routine, DocKind::Scene, DocKind::Recipe];
        self.engines
            .iter()
            .filter(|(h, _)| home.is_none_or(|x| x == h.as_str()))
            .map(|(_, e)| kinds.iter().map(|k| e.list(*k).len()).sum::<usize>())
            .sum()
    }
}

impl Default for Automation {
    fn default() -> Self {
        Automation::new()
    }
}

fn kind_of(s: &str) -> Option<DocKind> {
    Some(match s {
        "rules" | "rule" => DocKind::Rule,
        "routines" | "routine" => DocKind::Routine,
        "scenes" | "scene" => DocKind::Scene,
        "recipes" | "recipe" => DocKind::Recipe,
        _ => return None,
    })
}

/// One home as its engine sees it: its own devices and places only.
struct View<'a> {
    m: &'a Model,
    core: &'a Core,
    home: &'a str,
    /// Who last saved each document (`Automation::changed`), for
    /// `Home::saver_may`; none for a helper's formula.
    savers: Option<&'a Savers>,
    /// The causes of values a person stood behind, for `Home::value_cause`.
    causes: Option<&'a Causes>,
}

impl View<'_> {
    /// A device of this home, or one the common areas share with it.
    fn has_device(&self, id: &str) -> bool {
        self.m.device_home(id) == Some(self.home) || self.shared(id).is_some()
    }
    /// What the common areas share of a device with this home.
    fn shared(&self, id: &str) -> Option<crate::building::Shared> {
        crate::building::shared(self.m, self.home, id)
    }
    /// Whether a part of a device is this home's to read.
    fn has_part(&self, id: &str, part: &str) -> bool {
        self.m.device_home(id) == Some(self.home) || self.shared(id).is_some_and(|s| s.covers(part))
    }
    /// Whether a person is one of the home's people: everyone in a
    /// household, its members in a building.
    fn of_home(&self, person: &str) -> bool {
        !self.m.building.on || self.m.building.membership(self.home, person).is_some()
    }
}

impl Home for View<'_> {
    fn device(&self, id: &str) -> Option<rules::DeviceInfo> {
        let d = self.m.devices.get(id).filter(|_| self.has_device(id))?;
        Some(rules::DeviceInfo {
            id: d.id.clone(),
            name: d.name.clone(),
            kind: d.kind.clone(),
            // A shared device's room is the common areas', not this home's.
            place: d.place.clone().filter(|_| d.home == self.home),
            online: d.info.availability != homesm_protocol::Availability::Offline,
            firmware_too_old: crate::firmware::too_old(d),
            parts: d
                .info
                .parts
                .iter()
                .filter(|p| self.has_part(id, &p.part))
                .map(|p| rules::PartInfo {
                    id: p.part.clone(),
                    kind: Some(d.part_kind(&p.part)),
                    capabilities: p
                        .capabilities
                        .iter()
                        .map(|c| rules::PartCap {
                            capability: c.capability.clone(),
                            values: d.values_of(c),
                            features: c.features.clone(),
                            limits: c
                                .limits
                                .iter()
                                .map(|(k, l)| {
                                    (
                                        k.clone(),
                                        rules::ValueLimits {
                                            min: l.min,
                                            max: l.max,
                                            options: l.options.clone().unwrap_or_default(),
                                        },
                                    )
                                })
                                .collect(),
                        })
                        .collect(),
                })
                .collect(),
        })
    }
    fn device_ids(&self) -> Vec<String> {
        self.m
            .devices
            .values()
            .filter(|d| self.has_device(&d.id))
            .map(|d| d.id.clone())
            .collect()
    }
    fn place(&self, id: &str) -> Option<rules::PlaceInfo> {
        let p = self.m.places.get(id).filter(|p| p.home == self.home)?;
        Some(rules::PlaceInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            kind: p.kind.clone(),
            parent: p.parent.clone(),
        })
    }
    fn place_contains(&self, outer: &str, inner: &str) -> bool {
        self.m.place_home(outer) == Some(self.home) && self.m.place_contains(outer, inner)
    }
    fn value(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<rules::Current> {
        if !self.has_part(device, part) {
            return None;
        }
        let key: ValueNames = (device.into(), part.into(), capability.into(), value.into());
        let v = self.m.values.get(&key)?;
        Some(rules::Current {
            data: v.data.clone(),
            quality: v.quality,
            at: v.at,
            since: v.since,
        })
    }
    fn history(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        stat: rules::Stat,
        from: i64,
        to: i64,
    ) -> Option<f64> {
        // A shared device's history only when the grant gives it.
        if !self.has_part(device, part) || self.shared(device).is_some_and(|s| !s.history) {
            return None;
        }
        let key: ValueNames = (device.into(), part.into(), capability.into(), value.into());
        let id = *self.m.value_ids.get(&key)?;
        // What is not written yet first, then the files: a batch being
        // written is counted once.
        let points = crate::history::read_numbers_held(
            &self.core.cfg.data_dir,
            &self.core.history,
            id,
            (from, to),
            10_000,
        );
        let nums: Vec<f64> = points.iter().filter_map(|p| p.1).collect();
        stat.figure(&nums)
    }
    fn person(&self, id: &str) -> Option<rules::PersonInfo> {
        if !self.of_home(id) {
            return None;
        }
        crate::presence::info(self.m, self.home, id)
    }
    fn person_ids(&self) -> Vec<String> {
        self.m
            .people
            .keys()
            .filter(|p| self.of_home(p))
            .cloned()
            .collect()
    }
    fn zone(&self, id: &str) -> Option<String> {
        self.m.whereabouts.zone_name(self.home, id)
    }
    fn household(&self) -> rules::Household {
        crate::presence::household(self.m, self.home)
    }
    /// The home's own time zone and location, else the installation's.
    fn time_zone(&self) -> TimeZone {
        self.m.tz_of(self.home).clone()
    }
    fn location(&self) -> Option<(f64, f64)> {
        self.m.location_of(self.home)
    }
    fn needs_internet(&self, device: &str) -> bool {
        self.m
            .devices
            .get(device)
            .is_some_and(|d| crate::host::needs_internet(&d.module) && d.info.local != Some(true))
    }
    fn other_home(&self, device: &str) -> Option<String> {
        let d = self.m.devices.get(device).filter(|d| d.home == self.home)?;
        (d.module == crate::homes::MODULE).then(|| d.info.network.clone())?
    }
    fn other_home_state(&self, link: &str) -> Option<(bool, String)> {
        crate::homes::reachable(self.core, link)
    }
    fn quiet_hours(&self) -> Option<rules::QuietHours> {
        self.m.quiet.hours(self.home)
    }
    fn value_cause(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<Cause> {
        let key: ValueNames = (device.into(), part.into(), capability.into(), value.into());
        let since = self.m.values.get(&key).map(|v| v.since);
        self.causes?.cause_of(&key, since)
    }
    /// Chat is on in the home (never in a demo).
    fn chat_on(&self) -> bool {
        !self.core.demo_without_chat() && self.m.chat.on(self.home)
    }
    fn conversation(&self, id: &str) -> Option<rules::ConversationInfo> {
        if self.core.demo_without_chat() {
            return None;
        }
        crate::chat::rules::conversation(self.m, self.home, id)
    }
    fn people_group(&self, id: &str) -> Option<rules::PeopleGroup> {
        crate::chat::rules::people_group(self.m, self.home, id)
    }
    /// From who last saved the document and the conversation's members.
    fn saver_may(&self, kind: DocKind, id: &str, conversation: &str) -> bool {
        let saver = self
            .savers
            .and_then(|s| s.get(&(self.home.to_owned(), kind, id.to_owned())))
            .and_then(|(_, by)| by.as_deref());
        saver.is_some_and(|p| crate::chat::rules::is_member(self.m, self.home, conversation, p))
    }
    fn calendar_items(
        &self,
        reader: &rules::Reader,
        calendars: &[String],
        from: i64,
        to: i64,
    ) -> Vec<rules::CalItem> {
        calendar::items_as(
            self.core,
            self.m,
            self.home,
            reader,
            crate::calendar::Surface::Rule,
            calendars,
            from,
            to,
        )
    }
    fn calendar_item(&self, reader: &rules::Reader, cal: &str, occurrence: &str) -> Option<rules::CalItem> {
        let now = now_ms();
        let cals = [cal.to_owned()];
        calendar::items_as(
            self.core,
            self.m,
            self.home,
            reader,
            crate::calendar::Surface::Rule,
            &cals,
            now - homesm_rules::calendar::HORIZON_BACK_MS,
            now + homesm_rules::calendar::HORIZON_AHEAD_MS,
        )
        .into_iter()
        .find(|i| i.occurrence == occurrence)
    }
    fn calendar_info(&self, reader: &rules::Reader, cal: &str) -> Option<rules::CalInfo> {
        calendar::info_as(self.core, self.m, self.home, reader, cal)
    }
    fn calendars(&self, reader: &rules::Reader) -> Vec<rules::CalInfo> {
        calendar::list_as(self.core, self.m, self.home, reader)
    }
    fn day_types(&self, reader: &rules::Reader, day: i64, person: Option<&str>) -> Vec<rules::DayType> {
        calendar::day_types(self.core, self.m, self.home, reader, day, person)
    }
    fn list_items(&self, reader: Option<&rules::Reader>, lists: &[String]) -> Option<rules::ListText> {
        // An evaluation without a reader reads no list; a rule nobody saved
        // (a reader with no person) every list of the home.
        let reader = reader?;
        let seen = crate::calendar::lists_seen(self.m, self.home, reader.person.as_deref());
        let named: Vec<(&str, String)> = lists
            .iter()
            .filter(|l| seen.contains(l))
            .filter_map(|l| self.m.devices.get(l).map(|d| (l.as_str(), d.name.clone())))
            .collect();
        if named.is_empty() {
            return None;
        }
        let several = named.len() > 1;
        let read: Vec<String> = named.iter().map(|(id, _)| (*id).to_owned()).collect();
        let mut left = crate::lists::out::MAX_SAID;
        let mut parts = Vec::new();
        for (id, name) in named {
            let words = crate::lists::out::open_words(self.core, id);
            // Of several lists, those with nothing to do say nothing.
            if several && words.is_empty() {
                continue;
            }
            let n = words.len();
            let mut said: Vec<String> = words.into_iter().take(left).collect();
            left -= said.len();
            if n > said.len() {
                said.push(format!("+{}", n - said.len()));
            }
            let text = said.join(", ");
            parts.push(if several { format!("{name}: {text}") } else { text });
        }
        Some(rules::ListText {
            text: parts.join("; "),
            lists: read,
        })
    }
    fn list_seen(&self, person: Option<&str>, list: &str) -> Option<bool> {
        let d = self.m.devices.get(list)?;
        if d.module != crate::lists::MODULE || d.home != self.home {
            return None;
        }
        let sees = |p: &str| {
            crate::calendar::lists_seen(self.m, self.home, Some(p))
                .iter()
                .any(|l| l == list)
        };
        Some(match person {
            Some(p) => sees(p),
            // Everyone who lives in the home.
            None => self
                .person_ids()
                .iter()
                .filter(|p| {
                    crate::presence::info(self.m, self.home, p)
                        .is_some_and(|i| i.role == rules::Role::Resident)
                })
                .all(|p| sees(p)),
        })
    }
}

/// A home's engine among `engines`, made when first needed, with the
/// fired marks of its calendar triggers.
fn engine_in<'a>(
    engines: &'a mut BTreeMap<String, Engine>,
    marks: Option<&Arc<calendar::MarksStore>>,
    home: &str,
) -> &'a mut Engine {
    engines.entry(home.to_owned()).or_insert_with(|| {
        let mut e = Engine::new(rules::Limits::default());
        if let Some(store) = marks {
            let kept = store.read(home, now_ms());
            e.restore_marks(kept, now_ms());
            e.set_marks(Box::new(calendar::MarksDb::new(home, store.clone())));
        }
        e
    })
}

/// Runs `f` with one home as its engine sees it: for a helper's formula,
/// which is checked and worked out as a rule's expression is.
pub(crate) fn with_home<T>(core: &Core, home: &str, f: impl FnOnce(&dyn Home) -> T) -> T {
    let m = lock(&core.model);
    f(&View {
        m: &m,
        core,
        home,
        savers: None,
        causes: None,
    })
}

/// Runs `f` with a home's engine (made when it has none yet) and a view of
/// the home, then carries out what the engine asked for.
pub(crate) fn with_engine<T>(
    core: &Arc<Core>,
    home: &str,
    f: impl FnOnce(&mut Engine, &dyn Home, i64) -> T,
) -> T {
    let (out, outputs, marks, sooner) = {
        let mut a = lock(&core.auto);
        let Automation {
            engines,
            changed,
            causes,
            marks,
            ..
        } = &mut *a;
        let marks = marks.clone();
        let e = engine_in(engines, marks.as_ref(), home);
        let next = e.next_wake();
        let m = lock(&core.model);
        let now = now_ms();
        follow_pause(e, &m, home, now);
        e.set_held(core.makes_past());
        let view = View {
            m: &m,
            core,
            home,
            savers: Some(&*changed),
            causes: Some(&*causes),
        };
        let out = f(e, &view, now);
        let outputs = e.take_outputs();
        (out, outputs, marks, wakes_sooner(e, next))
    };
    // The runs' fired marks are on disk before their first steps go out.
    if let Some(m) = marks {
        m.flush();
    }
    if !outputs.is_empty() {
        carry_out(core, home, outputs);
    }
    if sooner {
        core.wake.notify_one();
    }
    out
}

/// Whether an engine wants to run before `next`, when it wanted to before.
/// Only then is the timer task (`commands::deadlines`) woken: it looks
/// through every timer of the core, and most readings move none.
fn wakes_sooner(e: &Engine, next: Option<i64>) -> bool {
    e.next_wake().is_some_and(|t| next.is_none_or(|n| t < n))
}

/// As [`with_engine`], for a home that has an engine: a home without
/// documents has nothing to tell.
fn with_existing(core: &Arc<Core>, home: &str, f: impl FnOnce(&mut Engine, &dyn Home, i64)) {
    let _ = with_existing_then(core, home, f);
}

/// As [`with_existing`], answering what `f` answered; `None` for a home
/// without an engine.
fn with_existing_then<T>(
    core: &Arc<Core>,
    home: &str,
    f: impl FnOnce(&mut Engine, &dyn Home, i64) -> T,
) -> Option<T> {
    let (out, outputs, marks, sooner) = {
        let mut a = lock(&core.auto);
        let Automation {
            engines,
            changed,
            causes,
            marks,
            ..
        } = &mut *a;
        let marks = marks.clone();
        let e = engines.get_mut(home)?;
        let next = e.next_wake();
        let m = lock(&core.model);
        let now = now_ms();
        follow_pause(e, &m, home, now);
        e.set_held(core.makes_past());
        let view = View {
            m: &m,
            core,
            home,
            savers: Some(&*changed),
            causes: Some(&*causes),
        };
        let out = f(e, &view, now);
        let outputs = e.take_outputs();
        (out, outputs, marks, wakes_sooner(e, next))
    };
    // The runs' fired marks are on disk before their first steps go out.
    if let Some(m) = marks {
        m.flush();
    }
    if !outputs.is_empty() {
        carry_out(core, home, outputs);
    }
    if sooner {
        core.wake.notify_one();
    }
    Some(out)
}

/// What a rule's trace says while its home's rules are paused.
const PAUSED: &str = "the building's administrators paused this home's rules";

/// An engine follows its home's pause, as the building keeps it.
fn follow_pause(e: &mut Engine, m: &Model, home: &str, now: i64) {
    let paused = m.building.on && m.building.paused(home).is_some();
    if paused != e.paused() {
        e.set_paused(paused.then(|| PAUSED.to_owned()), now);
    }
}

/// A home's rules paused or resumed (building.rs): its engine follows at
/// once, its running rules ending.
pub fn pause(core: &Arc<Core>, home: &str, paused: bool, by: &str) {
    if paused {
        tracing::info!("the rules of {home} are paused by {by}");
    }
    with_existing(core, home, |_, _, _| {});
}

/// Every home's engine follows the pauses as they are now.
pub fn pause_all(core: &Arc<Core>) {
    for_each(core, |_, _, _| {});
}

/// Runs `f` in every home that has an engine.
fn for_each(core: &Arc<Core>, mut f: impl FnMut(&mut Engine, &dyn Home, i64)) {
    let homes = lock(&core.auto).homes();
    for h in homes {
        with_existing(core, &h, &mut f);
    }
}

fn data_map(args: &BTreeMap<String, Data>) -> Map<String, Json> {
    args.iter()
        .map(|(k, v)| (k.clone(), serde_json::to_value(v).unwrap_or(Json::Null)))
        .collect()
}

/// Makes a notification for one person, from a home, and sends it to their
/// screens and channels; answers its id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn notify_one(
    core: &Arc<Core>,
    home: &str,
    person: &str,
    title: Option<&str>,
    message: &str,
    importance: &str,
    actions: &[rules::NotifyAction],
    cause: &Cause,
    at: i64,
) -> String {
    let rec = record(
        core, home, person, title, message, importance, actions, cause, at, None,
    );
    crate::messaging::fan_out(core, person, &rec, cause, false);
    rec.id
}

/// Makes a notification for one person, from a home, kept in HomeSM and
/// shown on their screens only, never sent to their channels (the energy's
/// weekly line, energy/digest.rs); answers its id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn keep_one(
    core: &Arc<Core>,
    home: &str,
    person: &str,
    title: Option<&str>,
    message: &str,
    importance: &str,
    actions: &[rules::NotifyAction],
    cause: &Cause,
    at: i64,
) -> String {
    record(
        core, home, person, title, message, importance, actions, cause, at, None,
    )
    .id
}

/// Makes a notification for one person, from a home, keeps it and shows
/// it on their screens; its channels are the caller's. `engine`: the
/// engine's notification it was made for, kept with it so that its answer
/// reaches the run after a restart ([`ENGINE_NOTE`]), and whether that run
/// waits for the answer ([`RULE_WAITS`]).
#[allow(clippy::too_many_arguments)]
fn record(
    core: &Arc<Core>,
    home: &str,
    person: &str,
    title: Option<&str>,
    message: &str,
    importance: &str,
    actions: &[rules::NotifyAction],
    cause: &Cause,
    at: i64,
    engine: Option<(&str, bool)>,
) -> NotificationRec {
    let nid = homesm_base::ids::new("n_");
    let mut body = json!({ "message": message, "importance": importance, "cause": cause, "home": home,
        "actions": actions.iter().map(|a| {
            let mut x = json!({ "id": a.id, "label": a.label });
            if let Some(l) = &a.link {
                x["link"] = json!(l);
            }
            x
        }).collect::<Vec<_>>() });
    if let Some(t) = title {
        body["title"] = json!(t);
    }
    if let Some((e, waits)) = engine {
        body[ENGINE_NOTE] = json!(e);
        if waits {
            body[RULE_WAITS] = json!(true);
        }
    }
    let rec = NotificationRec {
        id: nid.clone(),
        person: person.to_owned(),
        at,
        body,
        answered: None,
    };
    {
        let mut n = lock(&core.notifications);
        if n.len() >= crate::core::MAX_NOTIFICATIONS {
            n.pop_front();
        }
        n.push_back(rec.clone());
    }
    let r2 = rec.clone();
    core.db.post(move |dbs| {
        // A home that runs for months keeps no more than a new start would.
        let _ = dbs.home.execute(
            "DELETE FROM notification WHERE at < ?1",
            params![r2.at - crate::core::KEEP_NOTIFICATIONS_MS],
        );
        let _ = dbs.home.execute(
            "INSERT INTO notification (id, person, at, body, answered) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![r2.id, r2.person, r2.at, r2.body.to_string()],
        );
    });
    core.bus.send(
        Topic::Notification {
            person: person.to_owned(),
        },
        rec.json(),
    );
    rec
}

/// Makes room among the notifications that wait for an answer when they are
/// full: those the core no longer keeps go, since nobody can answer them; a
/// question that is still open stays, however many came after it.
fn open_notes(core: &Core) {
    if lock(&core.auto).notes.len() < MAX_OPEN_NOTES {
        return;
    }
    let kept: std::collections::HashSet<String> =
        lock(&core.notifications).iter().map(|n| n.id.clone()).collect();
    lock(&core.auto).notes.retain(|id, _| kept.contains(id));
}

/// What an unlock, a disarm or an opening is called on the notification
/// that asks for it, and on its button.
fn opening_words(capability: &str, device: &str) -> (String, &'static str) {
    match capability {
        "lock" => (format!("Unlock {device}?"), "Unlock"),
        "alarm_panel" => (format!("Disarm {device}?"), "Disarm"),
        _ => (format!("Open {device}?"), "Open"),
    }
}

/// Asks the arriving person to confirm a command of a home's rule that opens
/// the home, within [`rules::CONFIRM_MS`]; answers whether they did.
async fn confirmed(
    core: &Arc<Core>,
    home: &str,
    person: &str,
    device: &str,
    capability: &str,
    cause: &Cause,
) -> bool {
    let (name, who) = {
        let m = lock(&core.model);
        (
            m.devices
                .get(device)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| device.to_owned()),
            m.people.get(person).map(|p| p.name.clone()),
        )
    };
    let Some(who) = who else { return false };
    let (question, yes) = opening_words(capability, &name);
    let actions = [
        rules::NotifyAction {
            id: "confirm".into(),
            label: yes.into(),
            link: None,
        },
        rules::NotifyAction {
            id: "not_now".into(),
            label: "Not now".into(),
            link: None,
        },
    ];
    let message = format!("{question} {who} arrived home.");
    let nid = notify_one(
        core,
        home,
        person,
        Some(&name),
        &message,
        "high",
        &actions,
        cause,
        now_ms(),
    );
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut a = lock(&core.auto);
        if a.confirms.len() >= MAX_OPEN_NOTES {
            a.confirms.clear();
        }
        a.confirms.insert(nid.clone(), tx);
    }
    let r = tokio::time::timeout(std::time::Duration::from_millis(rules::CONFIRM_MS as u64), rx).await;
    lock(&core.auto).confirms.remove(&nid);
    // Nobody waits for it any more.
    crate::notifications::close(core, |n| n.id == nid, crate::notifications::NO_ANSWER);
    matches!(r, Ok(Ok(a)) if a == "confirm")
}

fn carry_out(core: &Arc<Core>, home: &str, outputs: Vec<Output>) {
    // The runs are kept at most once for the outputs taken together.
    let mut saved = false;
    for o in outputs {
        match o {
            Output::Presence { people, set, cause } => {
                let (core2, home) = (core.clone(), home.to_owned());
                tokio::spawn(async move { crate::presence::from_rule(&core2, &home, &people, set, cause) });
            }
            Output::SetHomeMode { mode, cause } => {
                let (core2, home) = (core.clone(), home.to_owned());
                tokio::spawn(async move { crate::presence::mode_from_rule(&core2, &home, mode, cause) });
            }
            Output::SwitchRule { rule, on, cause: _ } => {
                let (core2, home) = (core.clone(), home.to_owned());
                tokio::spawn(async move {
                    if let Err(e) = set_rule_enabled(&core2, &home, &rule, on).await {
                        tracing::warn!(rule = %rule, error = ?e, "a rule could not turn another rule on or off");
                    }
                });
            }
            Output::Command {
                op,
                device,
                part,
                capability,
                command,
                args,
                timeout_ms,
                cause,
                confirm,
                ignores_quiet_hours,
                by_hand,
                person,
                words,
            } => {
                if let Some(by) = crate::health::Issuer::of(&cause) {
                    let what = crate::health::what(&command, &data_map(&args));
                    lock(&core.auto)
                        .fights
                        .command(home, &device, &part, &capability, by, what, now_ms());
                }
                let core2 = core.clone();
                let home = home.to_owned();
                tokio::spawn(async move {
                    // After an arrival, what opens the home waits for the person.
                    if let Some(person) = &confirm
                        && !confirmed(&core2, &home, person, &device, &capability, &cause).await
                    {
                        with_existing(&core2, &home, |e, h, now| {
                            e.on_command_outcome(h, now, &op, Outcome::Failed, Some("not_confirmed"))
                        });
                        return;
                    }
                    // A program on this machine runs only with its owner's right, and
                    // a question uses MCP servers only with it.
                    // An action attached to calendar events runs with the rights of
                    // whoever attached it.
                    let attached = match attached_as(&core2, &home, &cause) {
                        Ok(a) => a,
                        Err(why) => {
                            with_existing(&core2, &home, |e, h, now| {
                                e.on_command_outcome(h, now, &op, Outcome::Failed, Some(&why))
                            });
                            return;
                        }
                    };
                    if let Err(why) = owner_may(&core2, &home, &cause, &device).and_then(|()| {
                        crate::ai_tools::owner_may(&core2, &home, &cause, &capability, &command, &args)
                    }) {
                        with_existing(&core2, &home, |e, h, now| {
                            e.on_command_outcome(h, now, &op, Outcome::Failed, Some(&why))
                        });
                        return;
                    }
                    let args = data_map(&args);
                    // A rule administers its own home, and only it; a run
                    // with a person behind it goes only as far as that
                    // person may go now (docs/contracts/rules.md, "The
                    // person behind a run").
                    let judged = match &person {
                        None => Ok(None),
                        Some(rp) => judge(&core2, &home, rp, &device, &part),
                    };
                    let (who, by_person) = match judged {
                        Ok(Some(j)) => (j.who, Some((j.name, j.device, j.protected))),
                        Ok(None) => (Who::home(&home), None),
                        Err(why) => {
                            left_out(&core2, &home, &op, &cause, &why);
                            return;
                        }
                    };
                    // One attached to calendar events has its saver's rights there.
                    let mut who = Who {
                        ignores_quiet_hours,
                        by_hand,
                        words,
                        ..who
                    };
                    let parent = cause.clone();
                    let as_person = attached.as_ref().map(|(p, _)| p.clone());
                    if let Some((person, rights)) = attached {
                        if by_person.is_some() {
                            // A run with a person behind it goes only as far
                            // as that person and whoever attached it may.
                            let may = attacher_may(
                                &core2,
                                &home,
                                &person,
                                &rights,
                                &device,
                                &part,
                                &capability,
                                &command,
                            );
                            if let Err(why) = may {
                                left_out(&core2, &home, &op, &cause, &why);
                                return;
                            }
                        } else {
                            who.person = Some(person);
                            who.rights = rights;
                        }
                    }
                    let r = commands::command(
                        &core2,
                        &who,
                        &device,
                        &part,
                        &capability,
                        &command,
                        &args,
                        timeout_ms,
                        cause,
                        None,
                    )
                    .await;
                    match r {
                        Ok(j) => {
                            let core_op = j["id"].as_str().unwrap_or_default().to_owned();
                            let state = j["state"].as_str().unwrap_or("running").to_owned();
                            // What quiet hours changed goes into the run's trace.
                            if let Some(q) = j.get("quiet_hours").cloned() {
                                with_existing(&core2, &home, |e, _, _| e.on_command_changed(&op, q));
                            }
                            if state == "running" {
                                let mut a = lock(&core2.auto);
                                if a.ops.len() >= MAX_PENDING_OPS {
                                    a.ops.clear();
                                }
                                a.ops.insert(core_op, (home, op));
                            } else {
                                let outcome = outcome_of(&state);
                                let ev = j["error"].as_str().or(j["evidence"].as_str()).map(str::to_owned);
                                // What it gave back is the core's own, never in the API's answer.
                                let result = lock(&core2.ops).get(&core_op).and_then(|o| o.result.clone());
                                with_existing(&core2, &home, |e, h, now| {
                                    e.on_command_result(h, now, &op, outcome, ev.as_deref(), result.as_ref())
                                });
                            }
                        }
                        Err(err) if by_person.is_some() && refuses_person(err.code) => {
                            // The person may not give it: left out, never sent.
                            let (name, dev, protected) = by_person.unwrap_or_default();
                            let why = if protected {
                                format!("not_allowed: {name} may not command {dev}, a protected kind")
                            } else {
                                format!("not_allowed: {name} may not control {dev}")
                            };
                            left_out(&core2, &home, &op, &parent, &why);
                        }
                        Err(err) => {
                            // A device too old for its module: the reason itself.
                            let msg = if err.code == "firmware_too_old" {
                                err.code.to_owned()
                            } else if let Some(p) = as_person.filter(|_| err.code == "forbidden") {
                                // Refused to the person an attached action runs as.
                                format!("not_allowed: {p}, who attached it to its events: {}", err.message)
                            } else {
                                err.message.clone()
                            };
                            with_existing(&core2, &home, |e, h, now| {
                                e.on_command_outcome(h, now, &op, Outcome::Failed, Some(&msg))
                            });
                        }
                    }
                });
            }
            Output::Notify {
                id,
                to,
                title,
                message,
                importance,
                actions,
                cause,
                picture,
                ignores_quiet_hours,
                // Whether its title or message holds a person's words: the
                // channels are given them, the activity log the placeholder.
                words,
                waits,
            } => {
                let at = now_ms();
                // During quiet hours a rule's notification arrives silently,
                // unless it is important.
                let importance =
                    if importance != "high" && !ignores_quiet_hours && crate::quiet::silences(core, home, at)
                    {
                        "low".to_owned()
                    } else {
                        importance
                    };
                let mut recs = Vec::new();
                for person in to {
                    let rec = record(
                        core,
                        home,
                        &person,
                        title.as_deref(),
                        &message,
                        &importance,
                        &actions,
                        &cause,
                        at,
                        (!actions.is_empty()).then_some((id.as_str(), waits)),
                    );
                    if picture.is_none() {
                        crate::messaging::fan_out(core, &person, &rec, &cause, words);
                    }
                    open_notes(core);
                    lock(&core.auto)
                        .notes
                        .insert(rec.id.clone(), (home.to_owned(), id.clone()));
                    recs.push((person, rec));
                }
                // The camera takes the picture once for every person's channels.
                if let Some(camera) = picture {
                    crate::messaging::fan_out_with_picture(core, home, recs, &cause, camera, words);
                }
                // Answered by the first of them while the others got theirs.
                if waits && !waited_for(core, home, &id) {
                    close_question(core, home, &id, None);
                }
            }
            Output::Say {
                clip_op,
                voice,
                text,
                voice_name,
                players,
                volume,
                cause,
                person,
                // Whether its text holds a person's words: the voice is
                // given them, the activity log the placeholder.
                words,
            } => {
                // A run with a person behind it says it only on the players
                // that person may control now, unless the rule names them:
                // each player's commands go as that person, judged as any
                // command of theirs on the one command path; each one left
                // out ends `not_allowed`, never sent.
                let mut play_as = std::collections::BTreeMap::new();
                let players: Vec<(String, String, String)> = match &person {
                    None => players,
                    Some(rp) => players
                        .into_iter()
                        .filter(|(op, d, p)| match judge(core, home, rp, d, p) {
                            Ok(None) => true,
                            Ok(Some(j)) => {
                                let refused = if j.protected {
                                    format!(
                                        "not_allowed: {} may not command {}, a protected kind",
                                        j.name, j.device
                                    )
                                } else {
                                    format!("not_allowed: {} may not control {}", j.name, j.device)
                                };
                                play_as.insert(op.clone(), crate::speech::PlayAs { who: j.who, refused });
                                true
                            }
                            Err(why) => {
                                left_out(core, home, op, &cause, &why);
                                false
                            }
                        })
                        .collect(),
                };
                if players.is_empty() {
                    // No player is left: no clip is made.
                    with_existing(core, home, |e, h, now| {
                        let why = "not_allowed: no player is left to say it on";
                        e.on_command_outcome(h, now, &clip_op, Outcome::Failed, Some(why))
                    });
                    continue;
                }
                let (core2, home2, cause2) = (core.clone(), home.to_owned(), cause.clone());
                let report: crate::speech::Report = Box::new(move |op, outcome, evidence| {
                    // Refused to the person behind the run: left out.
                    if outcome == crate::speech::NOT_ALLOWED {
                        left_out(&core2, &home2, op, &cause2, evidence);
                        return;
                    }
                    let o = outcome_of(outcome);
                    with_existing(&core2, &home2, |e, h, now| {
                        e.on_command_outcome(h, now, op, o, Some(evidence))
                    });
                });
                crate::speech::say(
                    core,
                    crate::speech::Saying {
                        who: Who {
                            words: if words {
                                vec!["text".to_owned()]
                            } else {
                                Vec::new()
                            },
                            ..Who::home(home)
                        },
                        clip_op,
                        voice,
                        text,
                        voice_name,
                        players,
                        volume,
                        cause,
                        play_as,
                    },
                    report,
                );
            }
            Output::RunStarted {
                kind,
                id,
                run,
                at,
                dry,
            } => {
                if !dry {
                    core.homes.active();
                }
                core.bus.send(Topic::Rules { home: home.to_owned() }, json!([{ "type": kind.as_str(), "id": id, "run": run, "started": format_rfc3339(at), "dry": dry, "state": entry_state(core, home, kind, &id) }]));
            }
            Output::RunEnded {
                kind,
                id,
                run,
                at,
                result,
            } => {
                save_traces(core, home, kind, &id);
                if result != "ignored" {
                    let name = lock(&core.auto)
                        .get(home, kind, &id)
                        .map(|d| d.name().to_owned())
                        .unwrap_or_default();
                    core.activity_in(
                        home,
                        "rule_run",
                        None,
                        None,
                        None,
                        Some(&id),
                        Some(&json!({ "type": kind.as_str(), "run": run })),
                        Some(if result == "finished" {
                            "confirmed"
                        } else {
                            "failed"
                        }),
                        Some(&Cause {
                            by: match kind {
                                DocKind::Routine => CauseBy::Routine,
                                DocKind::Scene => CauseBy::Scene,
                                _ => CauseBy::Rule,
                            },
                            id: Some(id.clone()),
                            parent: None,
                        }),
                        Some(format!("{name}: {result}")),
                    );
                }
                core.bus.send(Topic::Rules { home: home.to_owned() }, json!([{ "type": kind.as_str(), "id": id, "run": run, "ended": format_rfc3339(at), "result": result, "state": entry_state(core, home, kind, &id) }]));
            }
            // A step's message into chat's store, written by its key within
            // its `store_by`, what chat did told to the engine.
            Output::Message {
                key,
                conversation,
                parts,
                mention,
                reply_to,
                picture,
                actions,
                quiet,
                wait_until,
                source,
                cause,
                store_by,
            } => {
                let saver = owner_of(core, home, &cause).ok().flatten();
                let draft = crate::chat::write::HomeDraft {
                    key,
                    conversation,
                    parts: crate::chat::rules::stored_parts(&parts),
                    mention,
                    reply_to,
                    // The camera's picture: stored coming, the still
                    // taken with the run's cause and following as a change.
                    still: crate::chat::pictures::still(picture, &cause),
                    buttons: actions,
                    wait_until,
                    quiet,
                    source,
                    store_by,
                    saver,
                };
                tokio::spawn(crate::chat::rules::message(core.clone(), home.to_owned(), draft));
            }
            // The mark under a message said to the home, with the rule's
            // name as it is now.
            Output::MessageMark {
                message,
                conversation,
                mark,
                rule,
            } => {
                let rule = rule.map(|r| {
                    let name = lock(&core.auto)
                        .get(home, DocKind::Rule, &r)
                        .map_or_else(|| r.clone(), |d| d.name().to_owned());
                    (r, name)
                });
                tokio::spawn(crate::chat::rules::mark(
                    core.clone(),
                    home.to_owned(),
                    message,
                    conversation,
                    mark,
                    rule,
                ));
            }
            Output::NotifyWaitOver { id, answer } => {
                close_question(core, home, &id, answer.as_deref());
            }
            Output::MessageWaitOver { key } => {
                tokio::spawn(crate::chat::rules::wait_over(core.clone(), home.to_owned(), key));
            }
            // A run began to wait for an answer: the runs are kept now.
            Output::SaveRuns => {
                if !saved {
                    saved = true;
                    save_runs_now(core, home);
                }
            }
        }
    }
}

/// A command of a run with a person behind it, as that person gives it:
/// who they are in the home now, and what the evidence names.
struct Judged {
    who: Who,
    name: String,
    device: String,
    protected: bool,
}

/// How a command of a run with a person behind it is sent, judged against
/// that person as they are now (docs/contracts/rules.md, "The person behind
/// a run"): `None`, as any rule's command, when the rule names them and the
/// command is to a kind that is not protected; else with their own rights,
/// which the one command path checks as it checks their own commands (their
/// right for the device, for protected kinds on it, their hours). Their
/// sign-in, their membership of the home and the home network only (as it
/// was when they wrote or answered) are checked here as the access check
/// checks them for a request; a person who can no longer be found has no
/// right. `Err`: the evidence of a command left out.
fn judge(
    core: &Core,
    home: &str,
    rp: &RunPerson,
    device: &str,
    part: &str,
) -> Result<Option<Judged>, String> {
    let m = lock(&core.model);
    let d = m.devices.get(device);
    let dev = d.map_or_else(|| device.to_owned(), |d| d.name.clone());
    let protected = d.is_some_and(|d| Catalogue::get().is_protected_kind(&d.part_kind(part)));
    if rp.named && !protected {
        return Ok(None);
    }
    let lost = || {
        format!("not_allowed: the person behind the run can no longer be found, so it may not command {dev}")
    };
    let Some(p) = rp.person.as_deref().and_then(|id| m.people.get(id)) else {
        return Err(lost());
    };
    let Some(rights) = crate::building::rights_in(&m, p, home) else {
        return Err(lost());
    };
    if p.user.is_none() {
        return Err(format!(
            "not_allowed: {} does not sign in, so may not command {dev}",
            p.name
        ));
    }
    // At home is the home's own network, as a request from there has it.
    let peer = rp
        .at_home
        .then_some(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    if let Some(r) = crate::access::refusal(&rights, m.tz_of(home), peer, now_ms()) {
        return Err(match r {
            crate::access::Refusal::OutsideHours { .. } => {
                format!("not_allowed: {}'s rights do not apply now", p.name)
            }
            crate::access::Refusal::HomeNetworkOnly => format!(
                "not_allowed: {} may command {dev} only from the home's network",
                p.name
            ),
        });
    }
    Ok(Some(Judged {
        who: Who {
            person: Some(p.id.clone()),
            rights,
            home: Some(home.to_owned()),
            ignores_quiet_hours: false,
            by_hand: false,
            words: Vec::new(),
        },
        name: p.name.clone(),
        device: dev,
        protected,
    }))
}

/// Whether the one command path refused a person's command for their
/// rights: a right for the device or for protected kinds, their hours.
pub(crate) fn refuses_person(code: &str) -> bool {
    matches!(code, "forbidden" | "outside_hours" | "home_network_only")
}

/// Whether the person who attached a rule to calendar events may give a
/// command (`capability`, `command`) to a device's part, judged by all the
/// one command path judges a command of theirs by (`commands::command`):
/// their hours, their right to control it and to command a protected kind,
/// and, as a child of the home, a calendar's events they may not change. A
/// run that has a person behind it goes only as far as both may.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attacher_may(
    core: &Core,
    home: &str,
    person: &str,
    rights: &crate::model::Rights,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
) -> Result<(), String> {
    let m = lock(&core.model);
    let who = Who {
        person: Some(person.to_owned()),
        rights: rights.clone(),
        ..Who::home(home)
    };
    let d = m.devices.get(device);
    let dev = d.map_or_else(|| device.to_owned(), |d| d.name.clone());
    let now = now_ms();
    if let Some(v) = &rights.valid
        && !v.open_at(m.tz_of(home), now)
    {
        return Err(format!(
            "not_allowed: {person}, who attached it to its events: their rights do not apply now"
        ));
    }
    let protected = d.is_some_and(|d| Catalogue::get().is_protected_kind(&d.part_kind(part)));
    if commands::right_for(&m, &who, device, part) < Right::Control || (protected && !rights.protected_kinds)
    {
        return Err(format!(
            "not_allowed: {person}, who attached it to its events, may not control {dev}"
        ));
    }
    if capability == crate::calendars::CAP
        && matches!(command, "add_event" | "change_event" | "remove_event")
        && crate::calendars::kids::barred(&m, home, person, device)
    {
        return Err(format!(
            "not_allowed: {person}, who attached it to its events: {}",
            crate::calendars::kids::BARRED
        ));
    }
    Ok(())
}

/// A command left out for the person behind its run (`not_allowed`): it is
/// not sent and ends failed with `why` as its evidence, and the engine
/// hears of it also when the command does not wait for its outcome, so
/// that the mark under the message that started the run turns.
fn left_out(core: &Arc<Core>, home: &str, op: &str, cause: &Cause, why: &str) {
    with_existing(core, home, |e, h, now| {
        e.on_command_outcome(h, now, op, Outcome::Failed, Some(why));
        if let Some(run) = cause.parent.as_deref() {
            e.on_command_left_out(h, now, run);
        }
    });
}

/// How far the copies of a home's kept runs have come ([`save_runs_now`]).
#[derive(Default)]
struct RunCopies {
    /// The number of the last copy taken.
    taken: u64,
    /// The number of the last one that is on the disk, set by the writer.
    written: Arc<AtomicU64>,
}

/// Keeps a home's runs that wait, or waited, for an answer
/// (`Engine::save_kept_runs`), and the causes of values a person stood
/// behind, in `state.db` now: such a run began to wait, moved on or ended.
/// Taken now, and handed to the writer while the engines' lock
/// is still held, so that the writer keeps the copies in the order they
/// were taken: an older one never overwrites a newer one (`post` does not
/// wait). Written through to the disk at once, as the chat file's answer
/// that moved the run on is ([`runs_kept`]).
fn save_runs_now(core: &Arc<Core>, home: &str) {
    let mut a = lock(&core.auto);
    let Some(e) = a.engine(home) else { return };
    let kept = vec![
        (runs_key(home), e.save_kept_runs().to_string()),
        (CAUSES_KEY.to_owned(), a.causes.json().to_string()),
    ];
    let copies = a.run_copies.entry(home.to_owned()).or_default();
    copies.taken += 1;
    let (n, written) = (copies.taken, copies.written.clone());
    core.db.post(move |dbs| match write_state(dbs, &kept, true) {
        Ok(()) => written.store(n, Ordering::Release),
        Err(e) => tracing::warn!("the runs that wait for an answer were not written: {e}"),
    });
}

/// A removed rule's skips are gone on the disk too, so that a rule saved
/// again with its id after a restart has none. The rule is removed already:
/// a write that fails is logged, and the next write of the home's skips
/// takes them off.
pub(crate) async fn forget_skips(core: &Arc<Core>, home: &str, rule: &str) {
    let gate = lock(&core.auto).skip_writes.clone();
    let _turn = gate.lock().await;
    if let Err(e) = write_skips(core, home).await {
        tracing::warn!("the skips of {home} were not written after {rule} was removed: {e}");
    }
}

/// Writes a home's skips (`Engine::save_skips`) into `state.db` now, through
/// to the disk, and says whether that worked: one was made or taken back,
/// or its rule removed. Callers hold [`Automation::skip_writes`] across the
/// change and the write, so that the copies reach the disk in the order the
/// changes were made.
pub(crate) async fn write_skips(core: &Arc<Core>, home: &str) -> Result<(), String> {
    let kept = lock(&core.auto).engine(home).map(|e| e.save_skips().to_string());
    let Some(value) = kept else { return Ok(()) };
    let kept = [(skips_key(home), value)];
    core.db.call(move |dbs| write_state(dbs, &kept, true)).await
}

/// Waits until the last copy of a home's kept runs is on the disk, and
/// writes one more when it is not: a write that failed, or was lost behind a
/// full line. An answer that moved a run on is acknowledged only when this
/// says so, so that a power cut after it brings the run back from the
/// answer, never from the wait it ended.
pub(crate) async fn runs_kept(core: &Arc<Core>, home: &str) -> Result<(), String> {
    for again in [false, true] {
        if again {
            save_runs_now(core, home);
        }
        let copies = lock(&core.auto)
            .run_copies
            .get(home)
            .map(|c| (c.taken, c.written.clone()));
        let Some((taken, written)) = copies else {
            return Ok(());
        };
        // The writer takes its jobs in order: a call after the copy returns
        // once the copy was tried.
        if written.load(Ordering::Acquire) < taken {
            core.db.call(|_| Ok(())).await?;
        }
        if written.load(Ordering::Acquire) >= taken {
            return Ok(());
        }
    }
    Err("state.db: the runs that wait for an answer could not be written".into())
}

/// Keeps the answer of a notification, or of several copies of one question,
/// once the engine has it ([`answer_by`]): first the run it moved on, then
/// the notifications as answered. In this order a stop between the two leaves
/// a notification whose answer nothing waits for any more, never a run that
/// waits for an answer already given. Done again with the same answer it
/// changes nothing.
pub(crate) async fn answer_kept(
    core: &Arc<Core>,
    home: &str,
    notifications: Vec<String>,
    answer: &str,
) -> Result<(), String> {
    runs_kept(core, home).await?;
    let answer = answer.to_owned();
    core.db
        .call(move |dbs| {
            notifications
                .iter()
                .try_for_each(|id| crate::notifications::write(dbs, id, &answer))
        })
        .await
}

/// Writes keys of `automation_state` in the writer's order, without waiting.
fn post_state(core: &Core, kept: Vec<(String, String)>) {
    core.db.post(move |dbs| {
        if let Err(e) = write_state(dbs, &kept, false) {
            tracing::warn!("what the rules keep across a restart was not written: {e}");
        }
    });
}

/// Writes keys of `automation_state` in one transaction: all of them or
/// none. `through` writes them through to the disk before it answers
/// (`state.db` otherwise leaves that to the system, which a power cut may
/// undo for the last few seconds).
fn write_state(dbs: &Dbs, kept: &[(String, String)], through: bool) -> Result<(), String> {
    let sync = |mode: &str| dbs.state.execute_batch(&format!("PRAGMA synchronous = {mode}"));
    let write = || {
        if through {
            sync("FULL")?;
        }
        let tx = dbs.state.unchecked_transaction()?;
        for (k, v) in kept {
            tx.execute(
                "INSERT OR REPLACE INTO automation_state (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }
        tx.commit()
    };
    let written = write().map_err(|e: rusqlite::Error| format!("state.db: {e}"));
    if through && let Err(e) = sync("NORMAL") {
        tracing::warn!("state.db's writing could not be set to NORMAL: {e}");
    }
    written
}

fn outcome_of(state: &str) -> Outcome {
    match state {
        "confirmed" => Outcome::Confirmed,
        "sent" => Outcome::Sent,
        // A calendar write its module holds durably: a success, shown as it is.
        "stored" => Outcome::Stored,
        "failed" => Outcome::Failed,
        _ => Outcome::Unknown,
    }
}

// ------------------------------------------------------------------ inputs from the core

/// Saved runs that were waiting, and saved traces, read at start, by home;
/// and the causes of values a person stood behind.
pub struct Saved {
    pub runs: Vec<(String, Json)>,
    pub traces: Vec<(String, String, String, Json)>,
    pub causes: Json,
    /// Each home's runs left out by hand.
    pub skips: Vec<(String, Json)>,
}

/// The key of the causes of values a person stood behind in `state.db`.
const CAUSES_KEY: &str = "causes";

/// The key of a home's saved runs in `state.db`.
fn runs_key(home: &str) -> String {
    format!("runs/{home}")
}

/// The key of a home's skips in `state.db`.
fn skips_key(home: &str) -> String {
    format!("skips/{home}")
}

/// The key of a document's saved traces in `state.db`.
fn traces_key(home: &str, kind: DocKind, id: &str) -> String {
    format!("traces/{home}/{}/{id}", kind.as_str())
}

/// Reads what the engines saved in `state.db`: waiting runs and traces.
/// Keys written before homes (`runs`, `traces/<type>/<id>`) are the first
/// home's; a home's own keys win over them.
pub fn read_saved(state: &rusqlite::Connection) -> Saved {
    let mut saved = Saved {
        runs: Vec::new(),
        traces: Vec::new(),
        causes: Json::Null,
        skips: Vec::new(),
    };
    let Ok(mut st) = state.prepare("SELECT key, value FROM automation_state ORDER BY key") else {
        return saved;
    };
    let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else {
        return saved;
    };
    let mut runs: BTreeMap<String, (bool, Json)> = BTreeMap::new();
    let mut traces: BTreeMap<(String, String, String), (bool, Json)> = BTreeMap::new();
    for (k, v) in rows.flatten() {
        let Ok(j) = serde_json::from_str::<Json>(&v) else {
            continue;
        };
        if k == CAUSES_KEY {
            saved.causes = j;
        } else if k == "runs" {
            runs.entry(FIRST_HOME.to_owned()).or_insert((false, j));
        } else if let Some(h) = k.strip_prefix("runs/") {
            runs.insert(h.to_owned(), (true, j));
        } else if let Some(h) = k.strip_prefix("skips/") {
            saved.skips.push((h.to_owned(), j));
        } else if let Some(rest) = k.strip_prefix("traces/") {
            let parts: Vec<&str> = rest.splitn(3, '/').collect();
            match parts.as_slice() {
                [h, t, id] => {
                    traces.insert(((*h).into(), (*t).into(), (*id).into()), (true, j));
                }
                [t, id] => {
                    let e = traces
                        .entry((FIRST_HOME.into(), (*t).into(), (*id).into()))
                        .or_insert((false, j.clone()));
                    if !e.0 {
                        *e = (false, j);
                    }
                }
                _ => {}
            }
        }
    }
    saved.runs = runs.into_iter().map(|(h, (_, j))| (h, j)).collect();
    saved.traces = traces
        .into_iter()
        .map(|((h, t, id), (_, j))| (h, t, id, j))
        .collect();
    saved
}

/// A stored document: its home, type, id, text, when it was saved and by whom.
pub type Stored = (String, String, String, String, i64, Option<String>);

/// Loads the stored documents, each into its home's engine.
pub fn load_documents(core: &Arc<Core>, docs: Vec<Stored>) {
    type Doc = (String, String, String, i64, Option<String>);
    // The fired marks' connection, before any home's engine needs it: also
    // in a home with no documents yet, whose first rules are saved later.
    open_marks(core);
    let mut by_home: BTreeMap<String, Vec<Doc>> = BTreeMap::new();
    for (home, t, id, text, changed, by) in docs {
        by_home.entry(home).or_default().push((t, id, text, changed, by));
    }
    for (home, mut docs) in by_home {
        // Routines and scenes first, so that rules naming them check.
        docs.sort_by_key(|d| match d.0.as_str() {
            "routine" => 0,
            "scene" => 1,
            "recipe" => 2,
            _ => 3,
        });
        let mut changed = Vec::new();
        with_engine(core, &home, |e, h, now| {
            for (t, id, text, at, by) in docs {
                let Some(kind) = kind_of(&t) else { continue };
                match serde_json::from_str::<Json>(&text) {
                    Ok(doc) => {
                        // A rule reads calendars at the level of whoever saved it.
                        e.set_saver(kind, &id, by.clone());
                        e.load(doc, h, now);
                        changed.push(((home.clone(), kind, id), (at, by)));
                    }
                    Err(err) => tracing::warn!("automation {home} {t} {id}: cannot be read: {err}"),
                }
            }
            e.recheck_all(h, now);
        });
        lock(&core.auto).changed.extend(changed);
        chat_documents(core, &home);
    }
}

/// Opens the fired marks' connection to `state.db` once, and gives it to
/// any home's engine made before it, with the marks it kept.
fn open_marks(core: &Arc<Core>) {
    if lock(&core.auto).marks.is_some() {
        return;
    }
    let store = match calendar::open_marks(&core.cfg.data_dir) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("calendar triggers' fired marks: {e}");
            return;
        }
    };
    let mut a = lock(&core.auto);
    a.marks = Some(store.clone());
    let now = now_ms();
    for (home, e) in a.engines.iter_mut() {
        let kept = store.read(home, now);
        e.restore_marks(kept, now);
        e.set_marks(Box::new(calendar::MarksDb::new(home, store.clone())));
    }
}

/// At start, before the documents are loaded: the causes of values a person
/// stood behind come back, so that a `for` that counts again reads them.
pub fn restore_causes(core: &Core, saved: &Saved) {
    lock(&core.auto).causes = Causes::read(&saved.causes);
}

/// Puts back the traces and the waiting runs saved at the last stop, and
/// which open notifications an engine waits on.
pub fn restore(core: &Arc<Core>, saved: Saved) {
    let open: Vec<(String, String, String)> = lock(&core.notifications)
        .iter()
        .filter(|n| n.answered.is_none())
        .filter_map(|n| {
            let (h, e) = crate::notifications::rules_own(n)?;
            Some((n.id.clone(), h.to_owned(), e.to_owned()))
        })
        .take(MAX_OPEN_NOTES)
        .collect();
    {
        let mut a = lock(&core.auto);
        for (id, h, e) in open {
            a.notes.insert(id, (h, e));
        }
    }
    for (home, t, id, traces) in saved.traces {
        let (Some(kind), Ok(list)) = (kind_of(&t), serde_json::from_value::<Vec<rules::Trace>>(traces))
        else {
            continue;
        };
        with_existing(core, &home, |e, _, _| e.restore_traces(kind, &id, list));
    }
    // Once the documents are loaded, before the start catches calendar
    // moments up: a skip of a moment caught up late leaves it out too.
    for (home, skips) in saved.skips {
        with_existing(core, &home, |e, h, now| e.restore_skips(h, &skips, now));
    }
    for (home, runs) in saved.runs {
        with_existing(core, &home, |e, h, now| {
            let n = e.restore_runs(&runs, h, now);
            if n > 0 {
                tracing::info!("{n} rule runs of {home} that were waiting go on");
            }
        });
    }
    close_lost_questions(core);
}

/// Closes the copies nobody answered of a rule's question (`id`, the
/// engine's own) whose wait is over: with the answer that ended it, or as
/// dismissed when there was none. They are written closed only once the run
/// is on the disk as it went on ([`answer_kept`]): until then a power cut
/// brings its wait back, and the question must be open to be answered. Those
/// left open by a stop in between are closed at the next start
/// ([`close_lost_questions`]).
fn close_question(core: &Arc<Core>, home: &str, id: &str, answer: Option<&str>) {
    let answer = answer.unwrap_or(crate::notifications::NO_ANSWER);
    let closed = settle_question(core, home, id, answer);
    if closed.is_empty() {
        return;
    }
    let (core, home, answer) = (core.clone(), home.to_owned(), answer.to_owned());
    tokio::spawn(async move {
        if let Err(e) = answer_kept(&core, &home, closed, &answer).await {
            tracing::warn!("a question of {home}'s rules is over but was not written closed: {e}");
        }
    });
}

/// Marks the open copies of a rule's question as over and tells their
/// people's screens; the ids of those it closed, still to be written.
fn settle_question(core: &Core, home: &str, id: &str, answer: &str) -> Vec<String> {
    lock(&core.auto).notes.retain(|_, (h, e)| !(h == home && e == id));
    crate::notifications::settle(
        core,
        |n| crate::notifications::rules_own(n) == Some((home, id)),
        answer,
    )
}

/// Whether a run of this home waits for an answer to the engine's
/// notification `id`.
fn waited_for(core: &Core, home: &str, id: &str) -> bool {
    lock(&core.auto).engine(home).is_some_and(|e| e.waits_on(id))
}

/// Closes, at a start, the open questions of rules whose wait did not come
/// back: their run ended with the stop, or its rule changed since. One that
/// no run waited for stays open. In the safe mode no run is back yet, and
/// nothing is closed. What the runs are came from the disk, so nothing has
/// to be written before these.
fn close_lost_questions(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    let mut open: Vec<(String, String)> = lock(&core.notifications)
        .iter()
        .filter(|n| n.answered.is_none() && n.body.get(RULE_WAITS).is_some())
        .filter_map(crate::notifications::rules_own)
        .map(|(h, e)| (h.to_owned(), e.to_owned()))
        .collect();
    open.sort_unstable();
    open.dedup();
    for (home, id) in open {
        if !waited_for(core, &home, &id) {
            let answer = crate::notifications::NO_ANSWER;
            let closed = settle_question(core, &home, &id, answer);
            crate::notifications::post(core, closed, answer);
        }
    }
}

/// Saves the waiting runs of every home, at shutdown.
pub async fn save_state(core: &Arc<Core>) {
    let runs: Vec<(String, String)> = {
        let a = lock(&core.auto);
        a.engines
            .iter()
            .flat_map(|(h, e)| {
                [
                    (runs_key(h), e.save_runs().to_string()),
                    (skips_key(h), e.save_skips().to_string()),
                ]
            })
            .chain(std::iter::once((
                CAUSES_KEY.to_owned(),
                a.causes.json().to_string(),
            )))
            .collect()
    };
    let _ = core
        .db
        .call(move |dbs| {
            dbs.state
                .execute("DELETE FROM automation_state WHERE key = 'runs'", [])
                .map_err(|e| e.to_string())?;
            for (k, v) in runs {
                dbs.state
                    .execute(
                        "INSERT OR REPLACE INTO automation_state (key, value) VALUES (?1, ?2)",
                        params![k, v],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await;
}

fn save_traces(core: &Arc<Core>, home: &str, kind: DocKind, id: &str) {
    let traces = {
        let a = lock(&core.auto);
        let list = a.engine(home).map(|e| e.traces(kind, id)).unwrap_or_default();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
    };
    let key = traces_key(home, kind, id);
    let legacy = (home == FIRST_HOME).then(|| format!("traces/{}/{id}", kind.as_str()));
    core.db.post(move |dbs| {
        let _ = dbs.state.execute(
            "INSERT OR REPLACE INTO automation_state (key, value) VALUES (?1, ?2)",
            params![key, traces],
        );
        if let Some(l) = legacy {
            let _ = dbs
                .state
                .execute("DELETE FROM automation_state WHERE key = ?1", params![l]);
        }
    });
}

pub fn start(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    calendar::own_days_changed(core);
    for_each(core, |e, h, now| e.on_system(h, now, rules::SystemEvent::Started));
}

pub fn safe_mode_changed(core: &Arc<Core>) {
    if !core.is_safe_mode() {
        start(core);
    }
}

/// The homes whose rules hear a part of a device: its own, and in a
/// building the flats the common areas share that part with.
fn hearing(m: &Model, device: &str, part: &str) -> Vec<String> {
    let own = m.device_home(device).unwrap_or(FIRST_HOME).to_owned();
    let mut out = vec![own.clone()];
    if m.building.on {
        for g in m.building.grants.values().filter(|g| g.home == own) {
            if !out.contains(&g.to)
                && crate::building::shared(m, &g.to, device).is_some_and(|s| s.covers(part))
            {
                out.push(g.to.clone());
            }
        }
    }
    out
}

/// A value that changed: from what to what, and why.
pub type Changed = (ValueKey, Option<Data>, Data, Option<Cause>);

pub fn values_changed(core: &Arc<Core>, changes: Vec<Changed>) {
    if core.is_safe_mode() {
        return;
    }
    let now = now_ms();
    let (homes, sinces): (Vec<Vec<String>>, Vec<i64>) = {
        let m = lock(&core.model);
        changes
            .iter()
            .map(|c| {
                let since = m.values.get(&c.0).map_or(now, |v| v.since);
                (hearing(&m, &c.0.0, &c.0.1), since)
            })
            .unzip()
    };
    {
        // What a person stood behind is kept for each value it changed, and
        // written at once, so that a stop without warning (a power cut)
        // does not make a `for` that counts again after it judge as from
        // nobody: it fails closed. What goes is written with
        // the next copy; until then a cause kept too long only judges by
        // that person, never more widely.
        let mut a = lock(&core.auto);
        let mut kept = false;
        for ((k, _, _, cause), since) in changes.iter().zip(&sinces) {
            kept |= a.causes.note(k, cause.as_ref(), *since);
        }
        if kept {
            post_state(core, vec![(CAUSES_KEY.to_owned(), a.causes.json().to_string())]);
        }
    }
    let mut by_home: BTreeMap<String, Vec<Changed>> = BTreeMap::new();
    for (c, hs) in changes.into_iter().zip(homes) {
        for h in hs {
            by_home.entry(h).or_default().push(c.clone());
        }
    }
    for (home, list) in by_home {
        with_existing(core, &home, |e, h, now| {
            for (k, old, new, cause) in &list {
                e.on_value(h, now, &k.0, &k.1, &k.2, &k.3, old.as_ref(), new, cause.as_ref());
            }
        });
    }
}

/// Presence in a home changed: its rules hear it.
pub fn presence(core: &Arc<Core>, home: &str, input: &rules::PresenceInput) {
    if core.is_safe_mode() {
        return;
    }
    with_existing(core, home, |e, h, now| e.on_presence(h, now, input));
}

pub fn event(
    core: &Arc<Core>,
    device: &str,
    part: &str,
    capability: &str,
    event: &str,
    data: &BTreeMap<String, Data>,
) {
    if core.is_safe_mode() {
        return;
    }
    let homes = hearing(&lock(&core.model), device, part);
    for home in homes {
        with_existing(core, &home, |e, h, now| {
            e.on_event(h, now, device, part, capability, event, data)
        });
    }
}

pub fn system(core: &Arc<Core>, what: &str, module: Option<&str>) {
    if core.is_safe_mode() {
        return;
    }
    let ev = match (what, module) {
        ("module_failed", Some(m)) => rules::SystemEvent::ModuleFailed(m.to_owned()),
        ("module_recovered", Some(m)) => rules::SystemEvent::ModuleRecovered(m.to_owned()),
        ("device_unavailable", Some(d)) => rules::SystemEvent::DeviceUnavailable(d.to_owned()),
        ("device_available", Some(d)) => rules::SystemEvent::DeviceAvailable(d.to_owned()),
        ("device_left", Some(d)) => rules::SystemEvent::DeviceLeft(d.to_owned()),
        _ => return,
    };
    match &ev {
        // A module is the installation's: every home hears of it.
        rules::SystemEvent::ModuleFailed(_) | rules::SystemEvent::ModuleRecovered(_) => {
            for_each(core, |e, h, now| e.on_system(h, now, ev.clone()));
        }
        _ => {
            let home = module.map_or_else(|| FIRST_HOME.to_owned(), |d| core.home_of_device(d));
            with_existing(core, &home, |e, h, now| e.on_system(h, now, ev));
        }
    }
}

/// A command a rule sent ended; with what a confirmed one gave back (an
/// AI model's answer), which the rule may use.
pub fn command_outcome(
    core: &Arc<Core>,
    op: &str,
    outcome: &str,
    evidence: Option<&str>,
    result: Option<&BTreeMap<String, Data>>,
) {
    let engine_op = lock(&core.auto).ops.remove(op);
    if let Some((home, eop)) = engine_op {
        let o = outcome_of(outcome);
        with_existing(core, &home, |e, h, now| {
            e.on_command_result(h, now, &eop, o, evidence, result)
        });
    }
}

/// A notification was answered (or dismissed) by `by`: the confirmation
/// that waits for it, or the engine's run that waits for its answer, with
/// who answered as the run's person from then on.
pub fn answer_by(core: &Arc<Core>, notification: &str, action: &str, by: Option<rules::Answerer>) {
    // A ring of a wake-up alarm: Snooze or Stop.
    if crate::helpers::alarm::answered(core, notification, action) {
        return;
    }
    // A question about the home's holiday from a calendar's event.
    if crate::calendar_rules::answer(core, notification, action) {
        return;
    }
    // A wish from the Kids view: one answer closes it for everyone who got it.
    if crate::calendars::kids::wish_answered(core, notification, action) {
        return;
    }
    // A ready-made energy alert: the first "I'll look" closes it for everyone.
    if crate::energy::alerts::answered(core, notification, action) {
        return;
    }
    if let Some(tx) = lock(&core.auto).confirms.remove(notification) {
        let _ = tx.send(action.to_owned());
        return;
    }
    let eid = lock(&core.auto).notes.remove(notification);
    if let Some((home, eid)) = eid {
        with_existing(core, &home, |e, h, now| {
            e.on_answer_by(h, now, &eid, action, by.as_ref())
        });
    }
}

// ------------------------------------------------------------------ chat

/// A message of chat the home hears was stored (`chat::rules::stored`): its
/// rules hear it, a waiting step may take it, and the engine says the mark
/// under it. A home with no documents, or in the safe mode, has nothing for
/// it: a message said to it gets that mark ("Came too late" when it waited
/// more than 10 minutes).
pub(crate) fn message(core: &Arc<Core>, home: &str, msg: &rules::MessageIn) {
    let heard = if core.is_safe_mode() {
        None
    } else {
        with_existing_then(core, home, |e, h, now| e.on_message(h, now, msg))
    };
    if heard.is_none() && msg.said_to_home && msg.writer.is_some() && !msg.at_panel {
        let kind = if msg.waited_ms > rules::MESSAGE_LATE_MS {
            MarkKind::TooLate
        } else {
            MarkKind::Nothing
        };
        tokio::spawn(crate::chat::rules::mark(
            core.clone(),
            home.to_owned(),
            msg.id.clone(),
            msg.conversation.clone(),
            kind,
            None,
        ));
    }
}

/// What chat did with a step's message, told to the engine.
pub(crate) fn message_stored(core: &Arc<Core>, home: &str, key: &MessageKey, stored: rules::Stored) {
    with_existing(core, home, |e, h, now| e.on_message_stored(h, now, key, stored));
}

/// A press of a message's button, stored, told to the engine with who
/// pressed it.
pub(crate) fn message_answer(
    core: &Arc<Core>,
    home: &str,
    key: &MessageKey,
    button: &str,
    by: &rules::Answerer,
) {
    with_existing(core, home, |e, h, now| {
        let _ = e.on_message_answer(h, now, key, button, by);
    });
}

/// Whether a press of a message's button counts now (the engine's
/// `answer_counts`); `None` when nothing waits for an answer to it. Asked on
/// the writer: it takes the engines' lock, then the model's, as every
/// engine call does, and holds no other.
pub(crate) fn answer_counts(
    core: &Core,
    home: &str,
    key: &MessageKey,
    button: &str,
    person: &str,
) -> Option<bool> {
    let a = lock(&core.auto);
    let e = a.engine(home)?;
    let m = lock(&core.model);
    let view = View {
        m: &m,
        core,
        home,
        savers: Some(&a.changed),
        causes: Some(&a.causes),
    };
    e.answer_counts(&view, key, button, person)
}

/// Chat changed under the home's rules: chat was turned on or
/// off, passing on changed, or the home or a saver left a conversation. The
/// documents are checked again (`recheck`), and a step that waits in one of
/// `members` with nobody left whose answer counts ends `nobody`.
pub(crate) fn chat_changed(core: &Arc<Core>, home: &str, members: &[String], recheck: bool) {
    if core.is_safe_mode() && !recheck {
        return;
    }
    with_existing(core, home, |e, h, now| {
        if recheck {
            e.recheck_all(h, now);
        }
        for cv in members {
            e.on_conversation_changed(h, now, cv);
        }
    });
}

/// The groups of people changed: in every home, a step that waits for an
/// answer whose answers count by a group ends `nobody` when nobody whose
/// answer counts is still a member (docs/contracts/rules.md, "Results and
/// failures").
pub(crate) fn people_groups_changed(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    for_each(core, |e, h, now| e.on_people_groups_changed(h, now));
}

/// What chat knows of a home's documents (`chat::rules::Index`): its rules,
/// routines and scenes, which a message may link; and which of them use
/// chat, for "Who reads this" and Rule health: its rules that are on and not
/// archived, and its routines, with who last saved each. An assistant's
/// drafts, which do nothing until a person approves them, are left out.
/// Nothing while chat is off. Called after any change of the documents or
/// the drafts.
pub(crate) fn chat_documents(core: &Core, home: &str) {
    if !lock(&core.model).chat.on(home) {
        return;
    }
    let (documents, uses) = {
        let a = lock(&core.auto);
        let (mut documents, mut out) = (crate::chat::rules::Documents::new(), Vec::new());
        if let Some(e) = a.engine(home) {
            for k in [DocKind::Rule, DocKind::Routine, DocKind::Scene] {
                for d in e.list(k) {
                    // The drafts' lock is taken last (drafts.rs).
                    if crate::drafts::get(core, home, k, d.id()).is_some() {
                        continue;
                    }
                    let on = !matches!(d, rules::Document::Rule(r) if !r.enabled || r.archived);
                    let name = d.name().to_owned();
                    documents.insert((k, d.id().to_owned()), crate::chat::rules::Named { name, on });
                    if k == DocKind::Scene || !on {
                        continue;
                    }
                    let Some(u) = serde_json::to_value(d)
                        .ok()
                        .and_then(|j| crate::chat::rules::uses_of(&j))
                    else {
                        continue;
                    };
                    let (listens, writes, any, reply) = u;
                    out.push(crate::chat::rules::Use {
                        kind: k,
                        id: d.id().to_owned(),
                        name: d.name().to_owned(),
                        saver: a
                            .changed
                            .get(&(home.to_owned(), k, d.id().to_owned()))
                            .and_then(|(_, by)| by.clone()),
                        listens,
                        writes,
                        any,
                        reply,
                    });
                }
            }
        }
        (documents, out)
    };
    crate::chat::rules::set_documents(&mut lock(&core.model), home, documents, uses);
}

/// Every home's documents are checked again: a device, a place or a
/// setting changed.
pub fn recheck(core: &Arc<Core>) {
    for_each(core, |e, h, now| e.recheck_all(h, now));
}

/// The time zone or location of `homes` changed: each one's engine works its
/// times out again at once (rules.md, "Times are the home's"). A home
/// without documents has nothing to do.
pub fn time_changed(core: &Arc<Core>, homes: &[String]) {
    // In the safe mode nothing is evaluated: the timers are set again only.
    let safe = core.is_safe_mode();
    for home in homes {
        with_existing(core, home, |e, h, now| {
            if safe {
                e.recheck_all(h, now);
            } else {
                e.time_changed(h, now);
            }
        });
    }
}

pub fn tick(core: &Arc<Core>) {
    if core.is_safe_mode() {
        return;
    }
    let now = now_ms();
    let due: Vec<String> = lock(&core.auto)
        .engines
        .iter()
        .filter(|(_, e)| e.next_wake().is_some_and(|t| t <= now))
        .map(|(h, _)| h.clone())
        .collect();
    for home in due {
        with_existing(core, &home, |e, h, now| e.tick(h, now));
    }
}

pub fn next_wake(core: &Core) -> Option<i64> {
    if core.is_safe_mode() {
        return None;
    }
    lock(&core.auto)
        .engines
        .values()
        .filter_map(Engine::next_wake)
        .min()
}

/// The runs under way anywhere that wait for no time and no person
/// ([`Engine::busy`]): for the maker of a demo's home.
pub(crate) fn busy(core: &Core) -> Vec<String> {
    lock(&core.auto).engines.values().flat_map(Engine::busy).collect()
}

/// Starts a rule as one of its triggers would have ([`Engine::fire_told`]),
/// for the maker of a demo's home: its run's id. No part of the API leads
/// here.
pub(crate) fn fire_told(
    core: &Arc<Core>,
    home: &str,
    rule: &str,
    trigger: &str,
    facts: &serde_json::Map<String, Json>,
) -> Result<String, rules::NotStarted> {
    with_engine(core, home, |e, view, now| {
        e.fire_told(view, now, rule, trigger, facts)
    })
}

/// The result of a rule's run, with what its steps noted when it did not
/// end well; none once its trace is no longer kept.
pub(crate) fn run_result(core: &Core, home: &str, rule: &str, run: &str) -> Option<(String, String)> {
    let a = lock(&core.auto);
    let trace = a
        .engine(home)?
        .traces(DocKind::Rule, rule)
        .into_iter()
        .find(|t| t.run == run)?;
    let notes = trace
        .steps
        .iter()
        .filter_map(|s| {
            let bad = matches!(
                s.result.as_deref(),
                Some("failed" | "error" | "stopped" | "timed_out")
            );
            bad.then(|| match &s.note {
                Some(n) => format!("{}: {n}", s.id),
                None => s.id.clone(),
            })
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some((trace.result, notes))
}

/// The first moment a run under way anywhere waits for.
pub(crate) fn runs_wake(core: &Core) -> Option<i64> {
    lock(&core.auto)
        .engines
        .values()
        .filter_map(Engine::runs_wake)
        .min()
}

/// A home's documents of one type, as the API's `AutomationEntry`s.
pub fn list(core: &Arc<Core>, home: &str, kind: &str) -> Vec<Json> {
    let Some(k) = kind_of(kind) else { return Vec::new() };
    let ids: Vec<String> = lock(&core.auto)
        .engine(home)
        .map(|e| e.list(k).iter().map(|d| d.id().to_owned()).collect())
        .unwrap_or_default();
    ids.iter().filter_map(|id| entry(core, home, k, id)).collect()
}

/// The documents of one home, or of every home.
pub fn count(core: &Core, home: Option<&str>) -> usize {
    lock(&core.auto).count(home)
}

fn entry_state(core: &Core, home: &str, kind: DocKind, id: &str) -> Json {
    let a = lock(&core.auto);
    let mut st = a
        .engine(home)
        .and_then(|e| e.state(kind, id))
        .map(|s| serde_json::to_value(s).unwrap_or(Json::Null))
        .unwrap_or_else(|| json!({}));
    if let Some((t, by)) = a.changed.get(&(home.to_owned(), kind, id.to_owned())) {
        st["changed"] = json!(format_rfc3339(*t));
        if let Some(b) = by {
            st["changed_by"] = json!(b);
        }
    }
    crate::drafts::mark(core, home, kind, id, &mut st);
    st
}

fn entry(core: &Core, home: &str, kind: DocKind, id: &str) -> Option<Json> {
    let doc = {
        let a = lock(&core.auto);
        serde_json::to_value(a.get(home, kind, id)?).ok()?
    };
    let mut state = entry_state(core, home, kind, id);
    // It reads the Energy device of a home with energy off: it does not
    // fire until energy is on (energy/switch.rs).
    if crate::energy::switch::reads_while_off(&lock(&core.model), home, &doc) {
        state["energy_off"] = json!(true);
    }
    Some(json!({ "document": doc, "state": state }))
}

/// A removed home's documents, drafts and saved state go with it.
pub async fn remove_home(core: &Arc<Core>, home: &str) -> Result<(), ApiError> {
    {
        let mut a = lock(&core.auto);
        a.engines.remove(home);
        a.run_copies.remove(home);
        a.plans.forget_home(home);
        a.changed.retain(|(h, _, _), _| h != home);
        a.ops.retain(|_, (h, _)| h != home);
        a.notes.retain(|_, (h, _)| h != home);
    }
    crate::drafts::forget_home(core, home);
    let (h1, prefix) = (home.to_owned(), format!("traces/{home}/"));
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM automation WHERE home = ?1", params![h1])
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute("DELETE FROM automation_draft WHERE home = ?1", params![h1])
                .map_err(|e| e.to_string())?;
            // The record of the recipes the marketplace put in the home (marketplace.rs).
            dbs.home
                .execute("DELETE FROM marketplace_item WHERE home = ?1", params![h1])
                .map_err(|e| e.to_string())?;
            dbs.state
                .execute(
                    "DELETE FROM automation_state WHERE key = ?1 OR key = ?3 OR substr(key, 1, length(?2)) = ?2",
                    params![runs_key(&h1), prefix, skips_key(&h1)],
                )
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await?;
    Ok(())
}

/// A home's rules, routines, scenes and recipes: kind, id, name, and for a
/// rule whether it is on (every other document is "on").
pub fn documents_of(core: &Core, home: &str) -> Vec<(DocKind, String, String, bool)> {
    let a = lock(&core.auto);
    let Some(e) = a.engine(home) else {
        return Vec::new();
    };
    [DocKind::Rule, DocKind::Routine, DocKind::Scene, DocKind::Recipe]
        .into_iter()
        .flat_map(|k| {
            e.list(k).into_iter().map(move |d| {
                let on = match d {
                    rules::Document::Rule(r) => r.enabled,
                    _ => true,
                };
                (k, d.id().to_owned(), d.name().to_owned(), on)
            })
        })
        .collect()
}

/// Switches a home's rule on or off, as the core itself does (a rule's
/// `switch_rule`, documents set aside when residents move in and taken
/// over): stored, with no record of a change. As a save that changes only
/// `enabled` (`Engine::put_switch`): accepted when the rule's only problems
/// are `chat_off` and `not_member`, which it keeps (docs/contracts/rules.md,
/// "Chat").
pub async fn set_rule_enabled(core: &Arc<Core>, home: &str, id: &str, on: bool) -> Result<(), ApiError> {
    let doc = {
        let a = lock(&core.auto);
        let d = a
            .get(home, DocKind::Rule, id)
            .ok_or_else(|| ApiError::not_found("document"))?;
        serde_json::to_value(d).map_err(|e| ApiError::internal(e.to_string()))?
    };
    let mut doc = doc;
    doc["enabled"] = json!(on);
    let stored = with_engine(core, home, |e, h, now| e.put_switch(doc, h, now))
        .map_err(|p| ApiError::problems(problems_json(&p)))?;
    let text = serde_json::to_string(&stored).map_err(|e| ApiError::internal(e.to_string()))?;
    let (h2, id2, now) = (home.to_owned(), id.to_owned(), now_ms());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE automation SET document = ?1, changed = ?2 WHERE home = ?3 AND type = 'rule' AND id = ?4",
                    params![text, now, h2, id2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    chat_documents(core, home);
    core.bus.send(
        Topic::Rules {
            home: home.to_owned(),
        },
        json!([{ "type": "rule", "id": id, "saved": true }]),
    );
    Ok(())
}

/// The home's holiday layers moved (its areas changed, or holidays were
/// installed or removed; rules.md, "Calendars in rules"): every rule,
/// routine and scene that names a layer that went, in a calendar trigger's
/// `calendars` or a `{calendars}` node, names the one that took its place
/// (`moved`: from the old id to the new), as a saved set does, stored as
/// the core stores what it switches itself, with no change of its own in
/// the record (undoing the areas moves it back). Then every document of
/// the home is checked again: one that names a layer that went with none
/// in its place no longer checks, and says so, until it is changed or the
/// layer comes back.
pub async fn layers_moved(core: &Arc<Core>, home: &str, moved: &HashMap<String, String>) {
    let docs: Vec<(DocKind, String, Json)> = {
        let a = lock(&core.auto);
        let Some(e) = a.engine(home) else { return };
        [DocKind::Rule, DocKind::Routine, DocKind::Scene]
            .into_iter()
            .flat_map(|k| {
                e.list(k).into_iter().filter_map(move |d| {
                    let mut doc = serde_json::to_value(d).ok()?;
                    rename_calendars(&mut doc, moved).then(|| (k, d.id().to_owned(), doc))
                })
            })
            .collect()
    };
    for (kind, id, doc) in docs {
        let stored = match with_engine(core, home, |e, h, now| e.put(doc, h, now)) {
            Ok(d) => d,
            Err(p) => {
                tracing::warn!(
                    "{home} {} {id}: its holiday layer moved, but it does not check: {:?}",
                    kind.as_str(),
                    p.first().map(|x| &x.message)
                );
                continue;
            }
        };
        let Ok(text) = serde_json::to_string(&stored) else {
            continue;
        };
        let (h2, t, id2, now) = (home.to_owned(), kind.as_str().to_owned(), id.clone(), now_ms());
        let written = core
            .db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "UPDATE automation SET document = ?1, changed = ?2 WHERE home = ?3 AND type = ?4 AND id = ?5",
                        params![text, now, h2, t, id2],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await;
        if let Err(e) = written {
            tracing::warn!(
                "{home} {} {id}: its holiday layer moved, but it was not stored: {e}",
                kind.as_str()
            );
        }
        core.bus.send(
            Topic::Rules {
                home: home.to_owned(),
            },
            json!([{ "type": kind.as_str(), "id": id, "saved": true }]),
        );
    }
    with_existing(core, home, |e, h, now| e.recheck_all(h, now));
}

/// Renames the calendars `moved` names in every `calendars` list of a
/// document (a calendar trigger's, a `{calendars}` node's), each once;
/// whether any was.
fn rename_calendars(doc: &mut Json, moved: &HashMap<String, String>) -> bool {
    match doc {
        Json::Object(o) => {
            let mut changed = false;
            for (k, v) in o.iter_mut() {
                match v {
                    Json::Array(list) if k == "calendars" => {
                        let mut out: Vec<Json> = Vec::with_capacity(list.len());
                        for c in list.iter() {
                            let n = match c.as_str().and_then(|x| moved.get(x)) {
                                Some(to) => {
                                    changed = true;
                                    Json::String(to.clone())
                                }
                                None => c.clone(),
                            };
                            if !out.contains(&n) {
                                out.push(n);
                            }
                        }
                        *list = out;
                    }
                    _ => changed |= rename_calendars(v, moved),
                }
            }
            changed
        }
        Json::Array(a) => a.iter_mut().fold(false, |c, x| rename_calendars(x, moved) | c),
        _ => false,
    }
}

/// Removes every document of a home but those in `keep`, with their drafts,
/// runs and traces: the run of a move-out. The home's engine starts again
/// with the documents kept, a rule kept with `Some(on)` switched so.
pub async fn clear_home(
    core: &Arc<Core>,
    home: &str,
    keep: &[(DocKind, String, Option<bool>)],
) -> Result<usize, ApiError> {
    let (kept, gone): (Vec<Stored>, usize) = {
        let a = lock(&core.auto);
        let mut kept = Vec::new();
        let mut all = 0;
        if let Some(e) = a.engine(home) {
            for k in [DocKind::Rule, DocKind::Routine, DocKind::Scene, DocKind::Recipe] {
                for d in e.list(k) {
                    all += 1;
                    let Some((_, _, on)) = keep.iter().find(|(kk, id, _)| *kk == k && id == d.id()) else {
                        continue;
                    };
                    let mut doc = serde_json::to_value(d).map_err(|e| ApiError::internal(e.to_string()))?;
                    if let (DocKind::Rule, Some(on)) = (k, on) {
                        doc["enabled"] = json!(on);
                    }
                    let text = doc.to_string();
                    let (at, by) = a
                        .changed
                        .get(&(home.to_owned(), k, d.id().to_owned()))
                        .cloned()
                        .unwrap_or((now_ms(), None));
                    kept.push((
                        home.to_owned(),
                        k.as_str().to_owned(),
                        d.id().to_owned(),
                        text,
                        at,
                        by,
                    ));
                }
            }
        }
        let gone = all - kept.len();
        (kept, gone)
    };
    remove_home(core, home).await?;
    let rows = kept.clone();
    core.db
        .call(move |dbs| {
            for (h, t, id, text, at, by) in &rows {
                dbs.home
                    .execute(
                        "INSERT OR REPLACE INTO automation (home, type, id, document, changed, changed_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![h, t, id, text, at, by],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await?;
    if !kept.is_empty() {
        load_documents(core, kept);
    }
    core.bus.send(
        Topic::Rules {
            home: home.to_owned(),
        },
        json!([]),
    );
    Ok(gone)
}

/// Deletes one of a home's documents, as `DELETE /automation/{type}/{id}`
/// does: refused while another uses it.
pub async fn delete_document(core: &Arc<Core>, p: &Principal, k: DocKind, id: &str) -> Result<(), ApiError> {
    may_configure(p)?;
    let home = p.home.clone();
    if lock(&core.auto).get(&home, k, id).is_none() {
        return Err(ApiError::not_found("document"));
    }
    let skips = with_engine(core, &home, |e, _, _| e.remove(k, id))
        .map_err(|users| ApiError::conflict(format!("in use by {}", users.join(", "))))?;
    if skips {
        forget_skips(core, &home, id).await;
    }
    let (tt, id2, by, h2) = (
        k.as_str().to_owned(),
        id.to_owned(),
        p.person.clone(),
        home.clone(),
    );
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, &tt, &id2);
            dbs.home
                .execute(
                    "DELETE FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![h2, tt, id2],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&by), &format!("{tt}.deleted"), &id2, before)
        })
        .await?;
    lock(&core.auto).changed.remove(&(home.clone(), k, id.to_owned()));
    chat_documents(core, &home);
    crate::drafts::forget(core, &home, k, id);
    core.bus.send(
        Topic::Rules { home },
        json!([{ "type": k.as_str(), "id": id, "removed": true }]),
    );
    Ok(())
}

/// A kind of document by its name in a path (`rules`) or a document
/// (`rule`).
pub fn doc_kind(s: &str) -> Option<DocKind> {
    kind_of(s)
}

// ------------------------------------------------------------------ the API

/// When a saved rule's calendar triggers would fire in the next days.
#[derive(Deserialize)]
struct MomentsQuery {
    days: Option<i64>,
}

async fn rule_moments(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<MomentsQuery>,
) -> R {
    let days = q.days.unwrap_or(14);
    if !(1..=14).contains(&days) {
        return Err(ApiError::invalid("/days", "1 to 14 days"));
    }
    let asker = rules::Reader::person(p.person.clone());
    let j = {
        let a = lock(&core.auto);
        let e = a.engine(&p.home).ok_or_else(|| ApiError::not_found("rule"))?;
        e.get(DocKind::Rule, &id)
            .ok_or_else(|| ApiError::not_found("rule"))?;
        let m = lock(&core.model);
        let view = View {
            m: &m,
            core: &core,
            home: &p.home,
            savers: None,
            causes: None,
        };
        let now = now_ms();
        let (list, more) = e.moments(&view, now, DocKind::Rule, &id, days, &asker);
        let next = list
            .is_empty()
            .then(|| e.next_moment(&view, now, DocKind::Rule, &id, &asker))
            .flatten();
        calendar::moments_json(now, days, &list, more, next.as_ref())
    };
    Ok(axum::Json(j).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftMoments {
    document: Json,
    days: Option<i64>,
}

/// When a rule document, a draft, would fire: checked as a rule being
/// saved, and not stored.
async fn draft_moments(State(core): St, Auth(p): Auth, Body(b): Body<DraftMoments>) -> R {
    may_configure(&p)?;
    let days = b.days.unwrap_or(14);
    if !(1..=14).contains(&days) {
        return Err(ApiError::invalid("/days", "1 to 14 days"));
    }
    let saver = rules::Reader::person(p.person.clone());
    let j = with_engine(&core, &p.home, |e, h, now| {
        let doc = e
            .check_as(&b.document, h, Some(p.person.clone()))
            .map_err(|pr| ApiError::problems(problems_json(&pr)))?;
        let (list, more) = e.moments_of(h, now, &doc, doc.id(), &saver, days, &saver);
        let next = list
            .is_empty()
            .then(|| e.next_moment_of(h, now, &doc, doc.id(), &saver, &saver))
            .flatten();
        Ok::<Json, ApiError>(calendar::moments_json(now, days, &list, more, next.as_ref()))
    })?;
    Ok(axum::Json(j).into_response())
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/automation/check", post(check))
        .route("/automation/moments", post(draft_moments))
        .route("/automation/rules/{id}/moments", get(rule_moments))
        .route("/automation/recipes/{id}/use", post(use_recipe))
        .route("/automation/{type}", get(list_docs).post(add_doc))
        .route(
            "/automation/{type}/{id}",
            get(get_doc).put(put_doc).delete(delete_doc),
        )
        .route("/automation/{type}/{id}/run", post(run_doc))
        .route("/automation/{type}/{id}/stop", post(stop_doc))
        .route("/automation/{type}/{id}/traces", get(traces))
        .route(
            "/webhooks/{id}",
            crate::api::at_most(MAX_WEBHOOK_BODY, post(webhook)),
        )
        .merge(next::routes())
        .merge(crate::replay::routes())
}

type St = State<Arc<Core>>;
type R = Result<Response, ApiError>;

fn may_configure(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden("you may not change automations"))
    }
}

fn kind_path(t: &str) -> Result<DocKind, ApiError> {
    kind_of(t)
        .filter(|_| t.ends_with('s'))
        .ok_or_else(|| ApiError::not_found("kind of document"))
}

fn problems_json(p: &[rules::Problem]) -> Json {
    json!(
        p.iter()
            .map(|x| json!({ "at": x.at, "code": x.code.as_str(), "message": x.message }))
            .collect::<Vec<_>>()
    )
}

/// What stands in a document for a webhook's id, which is its secret, for
/// whoever may not change automations. It is no webhook's id itself, so a
/// document that is read so, copied and sent back is refused at its place,
/// never stored with an id everyone knows.
pub const HIDDEN_WEBHOOK: &str = "hidden";

/// `entry` ([`entry_of`]) without its webhooks' ids ([`HIDDEN_WEBHOOK`]):
/// those of its triggers and of what its steps wait for.
pub fn without_webhooks(mut entry: Json) -> Json {
    fn hide(j: &mut Json) {
        match j {
            Json::Object(o) => {
                if o.get("kind").and_then(Json::as_str) == Some("webhook")
                    && let Some(id) = o.get_mut("webhook")
                {
                    *id = json!(HIDDEN_WEBHOOK);
                }
                o.values_mut().for_each(hide);
            }
            Json::Array(a) => a.iter_mut().for_each(hide),
            _ => {}
        }
    }
    hide(&mut entry["document"]);
    entry
}

/// The documents of a home as `p` reads them.
pub fn list_for(core: &Arc<Core>, p: &Principal, kind: &str) -> Vec<Json> {
    let list = list(core, &p.home, kind);
    if may_configure(p).is_ok() {
        return list;
    }
    list.into_iter().map(without_webhooks).collect()
}

async fn list_docs(State(core): St, Auth(p): Auth, Path(t): Path<String>) -> R {
    let k = kind_path(&t)?;
    Ok(axum::Json(json!(list_for(&core, &p, k.plural()))).into_response())
}

async fn get_doc(State(core): St, Auth(p): Auth, Path((t, id)): Path<(String, String)>) -> R {
    let k = kind_path(&t)?;
    let mut e = entry(&core, &p.home, k, &id).ok_or_else(|| ApiError::not_found("document"))?;
    if may_configure(&p).is_err() {
        e = without_webhooks(e);
    }
    Ok(axum::Json(e).into_response())
}

async fn check(State(core): St, Auth(p): Auth, Body(doc): Body<Json>) -> R {
    // Checked as saving it would: the asker becomes its saver, whose
    // calendars and levels it reads (rules.md, "Calendars in rules").
    let r = with_engine(&core, &p.home, |e, h, _| {
        e.check_as(&doc, h, Some(p.person.clone()))
    });
    let problems = match r {
        Ok(_) => json!([]),
        Err(p) => problems_json(&p),
    };
    Ok(axum::Json(json!({ "problems": problems })).into_response())
}

/// Refuses a new document when every home together holds the most there
/// may be.
pub(crate) fn room_for_one(core: &Core) -> Result<(), ApiError> {
    if count(core, None) >= MAX_DOCUMENTS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            format!(
                "the homes have {MAX_DOCUMENTS} rules, routines, scenes and recipes together, the most there may be"
            ),
        ));
    }
    Ok(())
}

/// The devices of programs on this machine a document commands: each
/// command step's target that is one.
fn programs_named(m: &crate::model::Model, doc: &Json, out: &mut Vec<String>) {
    match doc {
        Json::Object(o) => {
            if o.get("do").and_then(Json::as_str) == Some("command")
                && let Some(d) = o
                    .get("target")
                    .and_then(|t| t.get("device"))
                    .and_then(Json::as_str)
                && m.devices.get(d).is_some_and(|x| x.module == commands::PROGRAMS)
                && !out.iter().any(|x| x == d)
            {
                out.push(d.to_owned());
            }
            for v in o.values() {
                programs_named(m, v, out);
            }
        }
        Json::Array(a) => {
            for v in a {
                programs_named(m, v, out);
            }
        }
        _ => {}
    }
}

/// A document that runs a program on this machine is saved only by a
/// person who may use it: the rule runs it with its owner's right.
fn refuse_programs(core: &Core, p: &Principal, doc: &Json) -> Result<(), ApiError> {
    let m = lock(&core.model);
    let mut named = Vec::new();
    programs_named(&m, doc, &mut named);
    for d in named {
        if p.device_right(&m, &d) < Right::Control {
            let name = m.devices.get(&d).map(|x| x.name.clone()).unwrap_or(d);
            return Err(ApiError::forbidden(format!(
                "you may not use the command {name}, so a rule you save may not either"
            )));
        }
    }
    Ok(())
}

/// Whether the person who last saved the document a command comes from
/// may still use a program on this machine; why not, when not.
pub(crate) fn owner_may(core: &Core, home: &str, cause: &Cause, device: &str) -> Result<(), String> {
    if lock(&core.model)
        .devices
        .get(device)
        .is_none_or(|d| d.module != commands::PROGRAMS)
    {
        return Ok(());
    }
    let Some(owner) = owner_of(core, home, cause)? else {
        return Ok(());
    };
    let id = cause.id.clone().unwrap_or_default();
    let m = lock(&core.model);
    let rights = m.people.get(&owner).map(|x| x.rights.clone()).unwrap_or_default();
    if m.right_of(Some(&owner), &rights, device) < Right::Control {
        let name = m.people.get(&owner).map(|x| x.name.clone()).unwrap_or(owner);
        return Err(format!(
            "not_allowed: {name}, who saved {id}, may no longer use this command"
        ));
    }
    Ok(())
}

/// What rule health says of a rule's calendars, at its saver's level.
pub(crate) fn calendar_issues(core: &Core, e: &Engine, home: &str, id: &str) -> Vec<Json> {
    let m = lock(&core.model);
    let view = View {
        m: &m,
        core,
        home,
        savers: None,
        causes: None,
    };
    e.calendar_health(&view, DocKind::Rule, id)
        .into_iter()
        .map(|(code, device, name)| {
            if device.is_empty() {
                json!({ "code": code })
            } else {
                json!({ "code": code, "device": device, "name": name })
            }
        })
        .collect()
}

/// A rule attached to calendar events (a calendar trigger with `events`,
/// rules.md, "Protected devices") runs its steps on devices with the
/// rights of the person who saved it: the person and their rights in the
/// home, none for any other rule, or why not when they left the home.
pub(crate) fn attached_as(
    core: &Core,
    home: &str,
    cause: &Cause,
) -> Result<Option<(String, crate::model::Rights)>, String> {
    if cause.by != homesm_base::CauseBy::Rule {
        return Ok(None);
    }
    let id = cause.id.clone().unwrap_or_default();
    let attached = lock(&core.auto)
        .engine(home)
        .and_then(|e| e.get(DocKind::Rule, &id))
        .is_some_and(|d| match d {
            rules::Document::Rule(r) => r
                .when
                .iter()
                .any(|t| matches!(&t.what, rules::doc::When::Calendar(c) if c.events.is_some())),
            _ => false,
        });
    if !attached {
        return Ok(None);
    }
    let Some(owner) = owner_of(core, home, cause)? else {
        return Ok(None);
    };
    let m = lock(&core.model);
    let rights = m
        .people
        .get(&owner)
        .filter(|_| crate::calendars::edit::of_home(&m, home, &owner))
        .and_then(|p| crate::building::rights_in(&m, p, home));
    match rights {
        Some(r) => Ok(Some((owner, r))),
        None => Err(format!(
            "calendar_steps_stopped: {owner}, who attached {id} to its events, left the home"
        )),
    }
}

/// The person who last saved the rule, routine or scene a command comes
/// from: `None` for a command of anything else, an error when no person
/// saved it.
pub(crate) fn owner_of(core: &Core, home: &str, cause: &Cause) -> Result<Option<String>, String> {
    let kind = match cause.by {
        homesm_base::CauseBy::Rule => DocKind::Rule,
        homesm_base::CauseBy::Routine => DocKind::Routine,
        homesm_base::CauseBy::Scene => DocKind::Scene,
        _ => return Ok(None),
    };
    let id = cause.id.clone().unwrap_or_default();
    let owner = lock(&core.auto)
        .changed
        .get(&(home.to_owned(), kind, id.clone()))
        .and_then(|(_, by)| by.clone());
    match owner {
        Some(o) => Ok(Some(o)),
        None => Err(format!(
            "not_allowed: {id} was saved by no person who may use this command"
        )),
    }
}

/// Whether a rule as sent differs from the one stored only in `enabled` and
/// `archived`: both as the engine writes them.
fn only_switched(core: &Core, home: &str, id: &str, doc: &Json) -> bool {
    let strip = |v: Option<Json>| {
        let mut v = v?;
        let o = v.as_object_mut()?;
        o.remove("enabled");
        o.remove("archived");
        Some(v)
    };
    let new = rules::doc::parse(doc)
        .ok()
        .and_then(|d| serde_json::to_value(d).ok());
    let old = lock(&core.auto)
        .get(home, DocKind::Rule, id)
        .and_then(|d| serde_json::to_value(d).ok());
    match (strip(new), strip(old)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Saves a document of a home as `POST /automation/{type}` does, or with
/// `id_from_path` as `PUT /automation/{type}/{id}` does: checked, stored,
/// recorded and told to the pages that show it.
pub(crate) async fn save(
    core: &Arc<Core>,
    p: &Principal,
    kind: DocKind,
    doc: Json,
    id_from_path: Option<&str>,
) -> Result<Json, ApiError> {
    may_configure(p)?;
    refuse_programs(core, p, &doc)?;
    crate::ai_tools::refuse(core, p, &doc)?;
    if doc.get("type").and_then(Json::as_str) != Some(kind.as_str()) {
        return Err(ApiError::problems(
            json!([{ "at": "/type", "code": "shape", "message": format!("this path takes a {}", kind.as_str()) }]),
        ));
    }
    let id = doc
        .get("id")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    if let Some(pid) = id_from_path
        && pid != id
    {
        return Err(ApiError::problems(
            json!([{ "at": "/id", "code": "shape", "message": "the id differs from the one in the path" }]),
        ));
    }
    let home = p.home.clone();
    let exists = lock(&core.auto).get(&home, kind, &id).is_some();
    if id_from_path.is_none() && exists {
        return Err(ApiError::conflict(
            "a document with this id exists; replace it with PUT",
        ));
    }
    if id_from_path.is_some() && !exists {
        return Err(ApiError::not_found("document"));
    }
    if !exists {
        room_for_one(core)?;
    }
    crate::drafts::refuse_use(core, &home, &doc, kind, &id)?;
    // A save that changes only whether a rule is on or archived keeps who
    // last saved it, and is not refused for chat's members, nor for chat
    // being off (docs/contracts/rules.md, "Only in conversations its saver
    // is in"). Any other rule or routine is saved only by a
    // member of each conversation it names; a recipe names none of the
    // home's own (its check refuses them) and runs nowhere.
    let saver = lock(&core.auto)
        .changed
        .get(&(home.clone(), kind, id.clone()))
        .map(|(_, by)| by.clone());
    let switch = exists && kind == DocKind::Rule && only_switched(core, &home, &id, &doc);
    if !switch && matches!(kind, DocKind::Rule | DocKind::Routine) {
        let problems = crate::chat::rules::saver_problems(&lock(&core.model), &home, &p.person, &doc);
        if !problems.is_empty() {
            return Err(ApiError::problems(problems_json(&problems)));
        }
    }
    let stored = with_engine(core, &home, |e, h, now| {
        if switch {
            e.put_switch(doc, h, now)
        } else {
            // Checked with the saver's calendars and levels.
            e.put_as(doc, h, now, Some(p.person.clone()))
        }
    })
    .map_err(|p| ApiError::problems(problems_json(&p)))?;
    let text = serde_json::to_string(&stored).map_err(|e| ApiError::internal(e.to_string()))?;
    let by = match (switch, saver) {
        (true, Some(was)) => was,
        _ => Some(p.person.clone()),
    };
    let (t, id2, by2, h2) = (kind.as_str().to_owned(), id.clone(), by.clone(), home.clone());
    let who = p.person.clone();
    let now = now_ms();
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, &t, &id2);
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO automation (home, type, id, document, changed, changed_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![h2, t, id2, text, now, by2],
                )
                .map_err(|e| e.to_string())?;
            crate::changes::record(&dbs.home, Some(&who), &format!("{t}.saved"), &id2, before)
        })
        .await?;
    lock(&core.auto)
        .changed
        .insert((home.clone(), kind, id.clone()), (now, by));
    // An approved draft is the person's document from now on: "Who reads
    // this" counts it once it is no draft.
    crate::drafts::forget(core, &home, kind, &id);
    chat_documents(core, &home);
    let e = entry(core, &home, kind, &id).ok_or_else(|| ApiError::internal("the document vanished"))?;
    core.bus.send(
        Topic::Rules { home: home.clone() },
        json!([{ "type": kind.as_str(), "id": id, "saved": true, "state": e["state"] }]),
    );
    Ok(e)
}

async fn add_doc(State(core): St, Auth(p): Auth, Path(t): Path<String>, Body(doc): Body<Json>) -> R {
    let k = kind_path(&t)?;
    let e = save(&core, &p, k, doc, None).await?;
    Ok((StatusCode::CREATED, axum::Json(e)).into_response())
}

async fn put_doc(
    State(core): St,
    Auth(p): Auth,
    Path((t, id)): Path<(String, String)>,
    Body(doc): Body<Json>,
) -> R {
    let k = kind_path(&t)?;
    let e = save(&core, &p, k, doc, Some(&id)).await?;
    Ok(axum::Json(e).into_response())
}

async fn delete_doc(State(core): St, Auth(p): Auth, Path((t, id)): Path<(String, String)>) -> R {
    may_configure(&p)?;
    let k = kind_path(&t)?;
    delete_document(&core, &p, k, &id).await?;
    // A document set aside when the residents moved in leaves the list.
    crate::building::moves::forget_set_aside(&core, &p.home, k, &id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize, Default)]
struct RunBody {
    args: Option<Json>,
    #[serde(default)]
    dry: bool,
    /// Start at this step, as if the steps before it had run.
    from: Option<String>,
    /// Values a dry run reads as if devices reported them.
    #[serde(default)]
    pretend: Vec<PretendIn>,
    /// How steps of a dry run end, pretended.
    #[serde(default)]
    pretend_steps: Vec<PretendStepIn>,
    /// The home's mode as a dry run reads it.
    pretend_home_mode: Option<String>,
    /// Try with this event: a dry run as an occurrence's moment would start it.
    pretend_calendar: Option<PretendCalendar>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PretendCalendar {
    calendar: String,
    occurrence: String,
    moment: String,
    trigger: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PretendStepIn {
    step: String,
    outcome: String,
    answer: Option<String>,
    /// With `answered`, for a `send_message`: who gave the answer.
    by: Option<String>,
    /// With `replied`: the reply's words.
    reply: Option<String>,
}

/// A pretended reply's words: 1 to 1,000 characters (`trigger.text`'s and
/// a `reply_into`'s limit).
const MAX_PRETENDED_REPLY: usize = 1000;

#[derive(Deserialize)]
struct PretendIn {
    value: PretendRef,
    data: Json,
}

#[derive(Deserialize)]
struct PretendRef {
    device: String,
    part: String,
    capability: String,
    value: String,
}

async fn run_doc(
    State(core): St,
    Auth(p): Auth,
    Path((t, id)): Path<(String, String)>,
    body: Option<Body<RunBody>>,
) -> R {
    let k = kind_path(&t)?;
    if p.rights.widest() < Right::Control {
        return Err(ApiError::forbidden("you may not run automations"));
    }
    let b = body.map(|Body(b)| b).unwrap_or_default();
    crate::drafts::refuse_run(&core, &p.home, k, &id, b.dry)?;
    let mut pretend = Vec::new();
    for (i, x) in b.pretend.into_iter().enumerate() {
        let data = serde_json::from_value::<homesm_base::Data>(x.data).map_err(|_| {
            ApiError::invalid(
                format!("/pretend/{i}/data"),
                "a value: true, false, a number or a text",
            )
        })?;
        pretend.push(rules::Pretend {
            device: x.value.device,
            part: x.value.part,
            capability: x.value.capability,
            value: x.value.value,
            data,
        });
    }
    let mut steps = Vec::new();
    for (i, x) in b.pretend_steps.into_iter().enumerate() {
        // A person's id as the contract writes it: `u_[a-z0-9_]{1,62}`.
        let person = |b: &str| {
            b.strip_prefix("u_").is_some_and(|r| {
                !r.is_empty()
                    && r.len() <= 62
                    && r.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            })
        };
        let outcome = match (x.outcome.as_str(), x.answer, x.by, x.reply) {
            ("failed", None, None, None) => rules::StepPretend::Failed,
            ("timed_out", None, None, None) => rules::StepPretend::TimedOut,
            ("reminded", None, None, None) => rules::StepPretend::Reminded,
            ("answered", Some(a), None, None) if !a.is_empty() && a.len() <= 64 => {
                rules::StepPretend::Answer(a)
            }
            ("answered", Some(a), Some(b), None) if !a.is_empty() && a.len() <= 64 && person(&b) => {
                rules::StepPretend::AnswerBy(a, b)
            }
            ("replied", None, None, Some(r)) if !r.is_empty() && r.chars().count() <= MAX_PRETENDED_REPLY => {
                rules::StepPretend::Replied(r)
            }
            _ => {
                return Err(ApiError::invalid(
                    format!("/pretend_steps/{i}"),
                    "failed, timed_out or reminded; answered with an answer, and by whom for a send_message; or replied with a reply",
                ));
            }
        };
        steps.push(rules::PretendStep {
            step: x.step,
            outcome,
        });
    }
    if steps.len() > 50 {
        return Err(ApiError::invalid("/pretend_steps", "at most 50 steps"));
    }
    if let Some(m) = &b.pretend_home_mode {
        let mode = rules::HomeMode::parse(m)
            .ok_or_else(|| ApiError::invalid("/pretend_home_mode", "home, away, night or holiday"))?;
        if !b.dry {
            return Err(ApiError::invalid(
                "/pretend_home_mode",
                "a pretended mode is only for a dry run",
            ));
        }
        pretend.push(rules::Pretend::home_mode(mode));
    }
    if let Some(pc) = &b.pretend_calendar {
        if !b.dry || k != DocKind::Rule {
            return Err(ApiError::invalid(
                "/pretend_calendar",
                "Try with this event is a dry run of a rule",
            ));
        }
        let moment: homesm_rules::doc::Moment = serde_json::from_value(json!(pc.moment))
            .ok()
            .filter(|m: &homesm_rules::doc::Moment| {
                !matches!(
                    m,
                    homesm_rules::doc::Moment::Busy
                        | homesm_rules::doc::Moment::Free
                        | homesm_rules::doc::Moment::DayType
                )
            })
            .ok_or_else(|| ApiError::invalid("/pretend_calendar/moment", "a moment of an event"))?;
        let run = calendar::try_with_event(
            &core,
            &p.home,
            &id,
            &p.person,
            pc.trigger.as_deref(),
            &pc.calendar,
            &pc.occurrence,
            moment,
        )
        .map_err(|e| ApiError::invalid("/pretend_calendar", e))?;
        let mut op = crate::ops::Op::new("run", p.cause(), Some(p.person.clone()));
        op.evidence = Some(format!("run {run}"));
        op.finish("done", None, None);
        let j = op.json();
        lock(&core.ops).insert(op);
        return Ok((StatusCode::ACCEPTED, axum::Json(j)).into_response());
    }
    let cause = p.cause();
    let run = try_for(
        &core,
        &p.home,
        k.as_str(),
        &id,
        b.args.as_ref(),
        b.dry,
        cause.clone(),
        b.from.as_deref(),
        &pretend,
        &steps,
    )?;
    let mut op = crate::ops::Op::new("run", cause, Some(p.person.clone()));
    op.evidence = Some(format!("run {run}"));
    op.finish("done", None, None);
    let j = op.json();
    lock(&core.ops).insert(op);
    Ok((StatusCode::ACCEPTED, axum::Json(j)).into_response())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StopBody {
    /// One run (`op_run_…`); left out, every run in progress and those
    /// waiting their turn.
    run: Option<String>,
}

/// Stops runs of a rule or routine in progress, by hand: one, or all.
async fn stop_doc(
    State(core): St,
    Auth(p): Auth,
    Path((t, id)): Path<(String, String)>,
    body: Option<Body<StopBody>>,
) -> R {
    let k = kind_path(&t)?;
    if p.rights.widest() < Right::Control {
        return Err(ApiError::forbidden("you may not stop automations"));
    }
    if !matches!(k, DocKind::Rule | DocKind::Routine) {
        return Err(ApiError::invalid(
            "/type",
            "only a rule's or a routine's runs are stopped",
        ));
    }
    if lock(&core.auto).get(&p.home, k, &id).is_none() {
        return Err(ApiError::not_found("document"));
    }
    let b = body.map(|Body(b)| b).unwrap_or_default();
    let cause = p.cause();
    // A run named by a cause's id (the activity log's) is the run itself.
    let run = b.run.as_deref().map(|r| rules::run_of_cause(r).to_owned());
    let stopped = with_engine(&core, &p.home, |e, h, now| {
        e.stop(h, now, k, &id, run.as_deref(), &cause, None)
    });
    if b.run.is_some() && stopped == 0 {
        return Err(ApiError::not_found("run in progress"));
    }
    Ok(axum::Json(json!({ "stopped": stopped })).into_response())
}

async fn traces(State(core): St, Auth(p): Auth, Path((t, id)): Path<(String, String)>) -> R {
    let k = kind_path(&t)?;
    // Only a person's session reads a conversation, and only where they
    // are a member (docs/contracts/rules.md, "Traces").
    let member = p.is_person().then_some(p.person.as_str());
    let j = traces_as(
        &core,
        &p.home,
        k.as_str(),
        &id,
        Some(&p.person),
        member,
        crate::calendar::Surface::App,
    )
    .ok_or_else(|| ApiError::not_found("document"))?;
    Ok(axum::Json(j).into_response())
}

/// A document's traces as a reader reads them: the calendar text its runs
/// kept as references filled in at the reader's level on a surface, and
/// what chat holds of a conversation hidden from all but `member`, a
/// person reading on their session who is in it (rules.md, "Traces").
pub fn traces_as(
    core: &Core,
    home: &str,
    kind: &str,
    id: &str,
    reader: Option<&str>,
    member: Option<&str>,
    surface: crate::calendar::Surface,
) -> Option<Json> {
    let mut j = traces_of(core, home, kind, id, member)?;
    let m = lock(&core.model);
    calendar::fill_traces(core, &m, home, reader, surface, &mut j);
    Some(j)
}

#[derive(Deserialize)]
struct UseRecipe {
    id: Option<String>,
    name: String,
    answers: Json,
    /// Makes the rule `id`, made from this recipe before, again from the
    /// recipe as it is now; it keeps whether it is on, its description and labels.
    #[serde(default)]
    update: bool,
}

async fn use_recipe(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<UseRecipe>) -> R {
    may_configure(&p)?;
    let recipe = lock(&core.auto)
        .get(&p.home, DocKind::Recipe, &id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("recipe"))?;
    let new_id =
        b.id.clone()
            .unwrap_or_else(|| homesm_base::ids::slug(&b.name, 50));
    let mut doc = rules::instantiate(&recipe, &b.answers, &new_id, &b.name)
        .map_err(|p| ApiError::problems(problems_json(&p)))?;
    if b.update {
        let old = lock(&core.auto)
            .get(&p.home, DocKind::Rule, &new_id)
            .and_then(|d| serde_json::to_value(d).ok())
            .ok_or_else(|| ApiError::not_found("rule"))?;
        if old.get("recipe").and_then(Json::as_str) != Some(id.as_str()) {
            return Err(ApiError::conflict(format!(
                "the rule {new_id} was not made from the recipe {id}"
            )));
        }
        for k in ["enabled", "description", "labels"] {
            match old.get(k) {
                Some(v) => doc[k] = v.clone(),
                None => {
                    if let Some(o) = doc.as_object_mut() {
                        o.remove(k);
                    }
                }
            }
        }
        let e = save(&core, &p, DocKind::Rule, doc, Some(&new_id)).await?;
        return Ok((StatusCode::OK, axum::Json(e)).into_response());
    }
    let e = save(&core, &p, DocKind::Rule, doc, None).await?;
    Ok((StatusCode::CREATED, axum::Json(e)).into_response())
}

/// The largest body a webhook takes: anyone may send one, whatever the id.
const MAX_WEBHOOK_BODY: usize = 64 * 1024;

/// A webhook's id is its secret: the home whose rule waits for it hears it.
async fn webhook(State(core): St, Path(id): Path<String>, body: Option<Body<Json>>) -> R {
    let b = body.map(|Body(b)| b).unwrap_or(Json::Null);
    let homes: Vec<String> = {
        let a = lock(&core.auto);
        a.engines
            .iter()
            .filter(|(_, e)| e.webhooks().contains(&id))
            .map(|(h, _)| h.clone())
            .collect()
    };
    let mut known = false;
    for home in homes {
        with_existing(&core, &home, |e, h, now| known |= e.on_webhook(h, now, &id, &b));
    }
    if known {
        Ok(StatusCode::ACCEPTED.into_response())
    } else {
        Err(ApiError::not_found("webhook"))
    }
}

#[allow(dead_code)]
fn unused(_: Quality, _: &Catalogue) {}

// ------------------------------------------------------------------ for the MCP server

/// One document with its state, as the API's `AutomationEntry`.
pub fn entry_of(core: &Core, home: &str, kind: &str, id: &str) -> Option<Json> {
    entry(core, home, kind_of(kind)?, id)
}

/// A document's name.
pub fn name_of(core: &Core, home: &str, kind: &str, id: &str) -> Option<String> {
    let k = kind_of(kind)?;
    lock(&core.auto).get(home, k, id).map(|d| d.name().to_owned())
}

/// A document's traces, newest first, as the API's `Trace`, as `reader`
/// may read them: a message of chat in a conversation they are not in keeps
/// none of its facts (`chat::rules::hide_traces`); `None`, a token or an AI
/// connection, is in none.
pub fn traces_of(core: &Core, home: &str, kind: &str, id: &str, reader: Option<&str>) -> Option<Json> {
    let k = kind_of(kind)?;
    let a = lock(&core.auto);
    let e = a.engine(home)?;
    let doc = serde_json::to_value(e.get(k, id)?).ok();
    let mut traces = serde_json::to_value(e.traces(k, id)).unwrap_or(Json::Null);
    crate::chat::rules::hide_traces(&lock(&core.model), home, reader, doc.as_ref(), &mut traces);
    Some(traces)
}

/// Runs a routine or applies a scene of a home for someone; answers the
/// run's id.
pub fn run_for(
    core: &Arc<Core>,
    home: &str,
    kind: &str,
    id: &str,
    args: Option<&Json>,
    dry: bool,
    cause: Cause,
) -> Result<String, ApiError> {
    try_for(core, home, kind, id, args, dry, cause, None, &[], &[])
}

/// As [`run_for`], from a step and with values a dry run reads as if devices
/// reported them.
#[allow(clippy::too_many_arguments)]
pub fn try_for(
    core: &Arc<Core>,
    home: &str,
    kind: &str,
    id: &str,
    args: Option<&Json>,
    dry: bool,
    cause: Cause,
    from: Option<&str>,
    pretend: &[rules::Pretend],
    steps: &[rules::PretendStep],
) -> Result<String, ApiError> {
    let k = kind_of(kind).ok_or_else(|| ApiError::not_found("kind of document"))?;
    if lock(&core.auto).get(home, k, id).is_none() {
        return Err(ApiError::not_found("document"));
    }
    with_engine(core, home, |e, h, now| {
        e.try_run(h, now, k, id, args, dry, cause, from, pretend, steps)
    })
    .map_err(|e| {
        if e.starts_with("there is no step") {
            ApiError::invalid("/from", e)
        } else if e.contains("is archived") {
            ApiError::conflict(e)
        } else if e.starts_with("pretended outcome") {
            ApiError::invalid("/pretend_steps", e)
        } else if e.starts_with("pretended") {
            ApiError::invalid("/pretend", e)
        } else if e.contains("no such") || e.starts_with("there is no") {
            ApiError::not_found("document")
        } else {
            ApiError::invalid("/args", e)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rule's question is answered however many notifications the home's
    /// rules sent while it waited, as long as it is kept to be answered.
    #[tokio::test]
    async fn a_question_is_answered_after_more_notifications_than_are_tracked() {
        use crate::api::tests::{As, call, home, person, session};
        let h = home().await;
        let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
        let s = session(&h.core, &amy);
        let doc = json!({ "format": 1, "type": "rule", "id": "ask", "name": "Arm?", "enabled": true,
            "when": [{ "id": "seven", "kind": "time", "at": "07:00" }],
            "then": [
                { "id": "ask", "do": "notify", "to": "everyone", "message": [{ "text": "Arm the alarm?" }],
                  "actions": [{ "label": "Arm", "answer": "arm" }], "wait": "PT30M" },
                { "id": "armed", "do": "notify", "to": "everyone", "message": [{ "text": "Armed" }] }
            ] });
        let post = async |path: &str, body: Json| {
            let r = call(&h.core, As::Cookie(&s), None, "POST", path, Some(body), &[]).await;
            assert!(r.status.is_success(), "{path}: {} {}", r.status, r.json);
        };
        post("/automation/rules", doc).await;
        // As many as fill the map beside the question, each let go by the
        // core's own list long since but for the last ones.
        let fill = |n: usize| {
            for _ in 0..n {
                let id = homesm_base::ids::random(12);
                lock(&h.core.auto).notes.insert(id, ("p_home".into(), "n".into()));
            }
        };
        let said = |what: &str| {
            let n = lock(&h.core.notifications);
            n.iter()
                .filter(|n| n.body["message"] == what)
                .map(|n| n.id.clone())
                .collect::<Vec<_>>()
        };
        fill(MAX_OPEN_NOTES - 1);
        post("/automation/rules/ask/run", json!({})).await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while said("Arm the alarm?").is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "it did not ask");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let question = said("Arm the alarm?").remove(0);
        assert_eq!(lock(&h.core.auto).notes.len(), MAX_OPEN_NOTES);
        // The next one finds it full: what nobody can answer goes.
        open_notes(&h.core);
        assert_eq!(lock(&h.core.auto).notes.len(), 1);
        let path = format!("/notifications/{question}/answer");
        post(&path, json!({ "action": "arm" })).await;
        while said("Armed").is_empty() {
            assert!(tokio::time::Instant::now() < deadline, "the run did not go on");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(said("Armed").len(), 1);
    }

    fn key(i: usize) -> ValueKey {
        (format!("d_{i}"), "main".into(), "onoff".into(), "on".into()).into()
    }

    #[test]
    fn the_causes_kept_are_those_a_person_stood_behind_and_at_most_their_limit() {
        let mut c = Causes::default();
        let by_person = Cause {
            by: CauseBy::Rule,
            id: Some("r".into()),
            parent: Some("op_run_abc_p".into()),
        };
        let by_nobody = Cause {
            parent: Some("op_run_abc".into()),
            ..by_person.clone()
        };
        assert!(c.note(&key(0), Some(&by_person), 1), "kept, and so written");
        assert_eq!(c.get(&key(0)), Some(by_person.clone()));
        // A later change nobody stood behind takes it away.
        assert!(!c.note(&key(0), Some(&by_nobody), 2));
        assert_eq!(c.get(&key(0)), None);
        assert!(!c.note(&key(1), None, 2));
        for i in 0..MAX_CAUSES + 3 {
            c.note(&key(i), Some(&by_person), i as i64);
        }
        assert_eq!(c.by.len(), MAX_CAUSES);
        assert_eq!(c.get(&key(0)), None, "the oldest gave way");
        assert!(c.get(&key(MAX_CAUSES + 2)).is_some());
        // Kept across a restart as they are.
        let back = Causes::read(&c.json());
        assert_eq!(back.by.len(), MAX_CAUSES);
        assert_eq!(back.get(&key(MAX_CAUSES + 2)), Some(by_person));
    }

    #[test]
    fn a_cause_let_go_past_the_limit_judges_as_lost_after_a_restart() {
        let mut c = Causes::default();
        let by_person = |run: &str| Cause {
            by: CauseBy::Rule,
            id: Some("r".into()),
            parent: Some(format!("op_run_{run}_p")),
        };
        // The front door's value changed at 100 for a run with a person.
        c.note(&key(0), Some(&by_person("door")), 100);
        // A value nobody stood behind, changed before the bound passed.
        c.note(&key(1), None, 150);
        // Then more changes a person stood behind than the bound holds.
        for i in 2..MAX_CAUSES + 3 {
            c.note(&key(i), Some(&by_person("scene")), 200 + i as i64);
        }
        assert_eq!(c.by.len(), MAX_CAUSES);
        assert_eq!(c.get(&key(0)), None, "the oldest gave way");
        // A restart: what was kept is read back.
        let back = Causes::read(&c.json());
        // The door's cause was let go: a person stood behind it whose run
        // can no longer be found, never nobody.
        let lost = back.cause_of(&key(0), Some(100)).expect("a cause");
        let run = lost.parent.as_deref().unwrap();
        assert!(rules::cause_has_person(run), "{lost:?}");
        assert!(!run.starts_with("op_run_door"), "names no run: {lost:?}");
        // Kept ones are as they were; a value whose data changed after the
        // last one let go had nobody behind it.
        assert_eq!(
            back.cause_of(&key(MAX_CAUSES + 2), Some(200 + MAX_CAUSES as i64 + 2)),
            Some(by_person("scene"))
        );
        assert_eq!(back.cause_of(&key(7_777), Some(10_000)), None);
        // Beyond what the ring of values let go holds, every value whose data
        // changed at or before the newest of those it let go may have had a
        // person behind it: judged so, never as nobody's.
        let mut c = back;
        for i in 0..MAX_CAUSES + MAX_LET_GO {
            c.note(&key(5_000 + i), Some(&by_person("more")), 10_000 + i as i64);
        }
        assert_eq!(c.let_go.len(), MAX_LET_GO);
        assert!(c.floor >= 100);
        let back = Causes::read(&c.json());
        assert_eq!((back.let_go.len(), back.floor), (MAX_LET_GO, c.floor));
        assert!(back.cause_of(&key(0), Some(100)).is_some());
        // Before any was let go, a cause not kept is nobody's.
        let mut fresh = Causes::default();
        fresh.note(&key(0), Some(&by_person("door")), 100);
        assert_eq!(Causes::read(&fresh.json()).cause_of(&key(1), Some(50)), None);
    }

    #[test]
    fn saved_state_of_before_homes_is_the_first_homes() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE automation_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO automation_state VALUES ('runs', '{\"a\":1}');
             INSERT INTO automation_state VALUES ('traces/rule/hall', '[1]');
             INSERT INTO automation_state VALUES ('traces/p_home/rule/hall', '[2]');
             INSERT INTO automation_state VALUES ('traces/p_flat/rule/hall', '[3]');
             INSERT INTO automation_state VALUES ('runs/p_flat', '{\"b\":2}');",
        )
        .unwrap();
        let s = read_saved(&c);
        assert_eq!(
            s.runs,
            vec![
                ("p_flat".into(), json!({"b": 2})),
                ("p_home".into(), json!({"a": 1}))
            ]
        );
        assert_eq!(
            s.traces,
            vec![
                ("p_flat".into(), "rule".into(), "hall".into(), json!([3])),
                ("p_home".into(), "rule".into(), "hall".into(), json!([2])),
            ]
        );
    }
}
