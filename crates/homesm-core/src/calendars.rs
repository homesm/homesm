//! Calendars (docs/contracts/api.md, "Calendars"; architecture.md, A90,
//! A91 and A94): the home's own calendars kept in HomeSM, whose events
//! people make in the UI, through the API and by rules, bring in from an
//! iCalendar file and write out as one, and the calendars a module syncs
//! (`calsync`), whose events stay in that module.
//!
//! Each calendar is a device with one part, `main`, and the capability
//! `calendar`. The events of calendars kept in HomeSM are in `home.db`
//! only (`calendar_event`, [`store`]); the core keeps in memory each
//! calendar's settings ([`Cal`]) and the horizon index of every calendar's
//! occurrences ([`crate::calendar`]), from which it makes every calendar's
//! values (`event`, `next_event`, `next_starts`, `today`) and events
//! (`started`, `ended`, `soon`, `reminder`) alike, under the calendar's own
//! module, at their exact times. A calendar kept in HomeSM fills its part
//! of the index from `home.db`, worked out again alone when it changes; a
//! synced one from its module's `calendar.horizon`. One task sleeps until
//! the next moment anything starts, ends, comes soon, reminds, or a home's
//! day begins, when the index moves on by a day.
//!
//! Every read goes through the one level function
//! ([`crate::calendar::seen`]); the log, values and topics carry an
//! event's text only when it is `full` for the whole household and not
//! private.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use homesm_base::time::{DAY, MINUTE, format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Data, Quality};
use homesm_ical::calendar as icalendar;
use homesm_ical::expand;
use homesm_ical::kept::{self, When};
use homesm_protocol as proto;
use homesm_protocol::CalendarOccurrence;
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::calendar::{self as cal, HomeHorizon, Level, Levels, Occurrence, Owner, Sharing};
use crate::core::{Core, lock};
use crate::events::Topic;

pub mod api;
pub mod command;
pub mod copies;
pub mod dav;
pub mod edit;
pub mod feeds;
pub mod forecast;
pub mod handover;
pub mod kids;
pub mod passwords;
pub mod places;
pub mod store;
pub mod synced;

pub const MODULE: &str = "calendars";
/// The module that syncs calendars of accounts and links.
pub const SYNC_MODULE: &str = "calsync";
pub(crate) const CAP: &str = icalendar::CAPABILITY;
pub(crate) const PART: &str = "main";
/// Calendars kept in HomeSM per home.
pub const MAX_CALENDARS: usize = 20;
/// Events of one calendar.
pub const MAX_EVENTS: usize = 1_000;
/// Characters in a title, in notes.
pub const MAX_TITLE: usize = 100;
pub const MAX_NOTES: usize = 500;
/// Steps of the expansion of one calendar's events, all together.
const MAX_STEPS: usize = homesm_ical::ical::MAX_STEPS;
/// Changes of one event on its own.
pub const MAX_OVERRIDES: usize = kept::MAX_OVERRIDES;
/// People one calendar or event is for.
pub const MAX_PEOPLE: usize = 10;
/// How long the removal of an event can be undone.
pub const UNDO_FOR: i64 = 30 * homesm_base::time::SECOND;
/// Undos of removals kept at once, of every home; the oldest goes first.
pub const MAX_UNDOS: usize = 16;

/// One calendar's settings and state, held for every calendar the core
/// makes values for.
#[derive(Debug, Clone)]
pub struct Cal {
    pub home: String,
    /// Its device's module: [`MODULE`], or [`SYNC_MODULE`].
    pub module: String,
    pub soon: u32,
    pub sharing: Arc<Sharing>,
    pub colour: Option<String>,
    /// `days_off` or `vacation`.
    pub mark: Option<String>,
    /// A linked CalDAV or iCloud calendar is shown and edited.
    pub edit: bool,
    /// A synced calendar's minutes between reads.
    pub every: Option<u32>,
    /// When its owner left the home (it is deleted 30 days after).
    pub hidden_since: Option<i64>,
    /// Its events (a calendar kept in HomeSM), or the objects its module
    /// keeps of it.
    pub events: usize,
    /// How it stands with its account, as its module last said.
    pub sync: Option<proto::CalendarState>,
    /// The last `calendar.horizon` version taken.
    pub version: u64,
    /// Up to when its moments have been sent.
    pub fired_to: i64,
}

impl Cal {
    pub fn kept(&self) -> bool {
        self.module == MODULE
    }
    /// `homesm`, `link`, `google`, `microsoft` or `caldav`.
    pub fn source(&self) -> &str {
        if self.kept() {
            return "homesm";
        }
        match self.sync.as_ref().map(|s| s.account.provider.as_str()) {
            Some("google") => "google",
            Some("microsoft") => "microsoft",
            Some("icloud" | "caldav") => "caldav",
            _ => "link",
        }
    }
}

/// Every calendar's settings, by device id, and every home's index.
#[derive(Default)]
pub struct Calendars {
    pub cals: HashMap<String, Cal>,
    pub index: HashMap<String, HomeHorizon>,
    /// A home's `personal_level` (GET /calendar/settings): what others see
    /// of a personal calendar until its owner shares more.
    pub personal_level: HashMap<String, Level>,
    /// Each person's calendar view as last given, by (home, person), with
    /// when it was last written: a change of its last view alone is
    /// written at most once a minute (at most 1,000 held).
    pub views: HashMap<(String, String), (Json, i64)>,
    /// Removals of events that can still be undone, the oldest first
    /// ([`UNDO_FOR`], at most [`MAX_UNDOS`]).
    pub undos: std::collections::VecDeque<Undo>,
    /// What the core keeps of synced events itself (`calendar_synced`):
    /// their people and colour, by calendar and event, set by those who may
    /// change the event (at most 5,000 a calendar, as its objects).
    pub synced: HashMap<String, HashMap<String, SyncedMark>>,
    /// The calendar app passwords, by login name ([`passwords`]).
    pub passwords: HashMap<String, passwords::Password>,
    /// Failed CalDAV sign-ins, apart from the people's own (A83).
    pub dav_attempts: crate::access::Attempts,
    /// The calendars' feeds, by calendar ([`feeds`]).
    pub feeds: HashMap<String, feeds::Feed>,
    /// Wrong feed addresses, by network.
    pub feed_attempts: crate::access::Attempts,
    /// Whose the calendars an open `link_calendar` conversation adds are,
    /// by the conversation's id (at most [`MAX_LINKING`], each for
    /// [`crate::installation::FLOW_MS`] after its last step).
    pub linking: HashMap<String, Linking>,
    /// Calendars just linked, seen by their linker alone until their first
    /// `calendar.state` says whether the account owns them.
    pub linked: HashMap<String, Linking>,
    /// Wishes from the Kids view ([`kids`]).
    pub wishes: kids::Wishes,
    /// New synced events' people, colour, place, icon, star and lists, until
    /// their module names the event ([`synced::MAX_PENDING_MARKS`], each for
    /// [`synced::PENDING_FOR`]).
    pub pending_marks: std::collections::VecDeque<synced::PendingMarks>,
    /// The weather at events' places, by point, in memory only
    /// ([`forecast`]: 30 minutes, at most 64 points).
    pub forecasts: forecast::Cache,
}

/// Who links a calendar, and whose it is.
#[derive(Debug, Clone)]
pub struct Linking {
    pub owner: Owner,
    pub linker: String,
    pub until: i64,
}

/// Open `link_calendar` conversations remembered at once.
pub const MAX_LINKING: usize = 64;

/// A `link_calendar` conversation started: the calendars it adds are the
/// asker's (`me`), or the home's for one who may configure it (`home`).
pub fn linking(core: &Core, flow: &str, owner: Owner, linker: &str) {
    let now = now_ms();
    let mut c = lock(&core.calendars);
    c.linking.retain(|_, l| l.until > now);
    if c.linking.len() >= MAX_LINKING
        && let Some(oldest) = c
            .linking
            .iter()
            .min_by_key(|(_, l)| l.until)
            .map(|(f, _)| f.clone())
    {
        c.linking.remove(&oldest);
    }
    c.linking.insert(
        flow.to_owned(),
        Linking {
            owner,
            linker: linker.to_owned(),
            until: now + crate::installation::FLOW_MS,
        },
    );
}

/// A step of a `link_calendar` conversation: it stays open as long.
pub fn linking_moved(core: &Core, flow: &str) {
    if let Some(l) = lock(&core.calendars).linking.get_mut(flow) {
        l.until = now_ms() + crate::installation::FLOW_MS;
    }
}

/// The settings a calendar a `link_calendar` conversation added starts
/// with (api.md, "Synced calendars"): the conversation's starter's, or the
/// home's when they chose it, seen by the linker alone until its first
/// `calendar.state` says whether the account owns it. A conversation the
/// core no longer knows (it started again meanwhile) gives the home's,
/// at the home's personal level.
fn linked_row(core: &Core, id: &str) -> Option<SettingsRow> {
    let (flow, home) = {
        let m = lock(&core.model);
        let d = m.devices.get(id)?;
        if d.module != SYNC_MODULE {
            return None;
        }
        (d.info.flow.clone()?, d.home.clone())
    };
    let known = lock(&core.calendars).linking.get(&flow).cloned();
    let known = known.or_else(|| {
        core.host.flow_person(&flow).map(|p| Linking {
            owner: Owner::Person(p.clone()),
            linker: p,
            until: 0,
        })
    });
    let levels = match &known {
        Some(l) => Levels {
            others: Level::Hidden,
            people: vec![(l.linker.clone(), Level::Full)],
            groups: Vec::new(),
        },
        None => Levels::all(
            lock(&core.calendars)
                .personal_level
                .get(&home)
                .copied()
                .unwrap_or(Level::Busy),
        ),
    };
    let owner = known.as_ref().map_or(Owner::Home, |l| l.owner.clone());
    if let Some(l) = known {
        lock(&core.calendars).linked.insert(id.to_owned(), l);
    }
    Some(SettingsRow {
        device: id.to_owned(),
        soon: i64::from(icalendar::SOON.1),
        owner: Some(owner.as_str().to_owned()),
        levels: Some(levels.json().to_string()),
        ..SettingsRow::default()
    })
}

/// The settings of a calendar of `calsync` that this home's settings do not
/// hold and that no set-up conversation names: one linked on this machine
/// after the backup the home was restored from. The module keeps its `private/` on the machine
/// (module-protocol.md, "What a module must also do"), so its account was
/// given for settings this home does not have: it is nobody's, hidden from
/// everyone but the administrators, who see it at `busy` and remove it, and
/// it goes with its account after [`LEFT_DAYS`] ([`sweep_left`]). Never a
/// home calendar at `full`.
fn orphan_row(id: &str, now: i64) -> SettingsRow {
    SettingsRow {
        device: id.to_owned(),
        soon: i64::from(icalendar::SOON.1),
        levels: Some(Levels::all(Level::Hidden).json().to_string()),
        hidden_since: Some(now),
        ..SettingsRow::default()
    }
}

/// Keeps an [`orphan_row`] in `home.db`, unless the calendar has a row.
async fn keep_orphan(core: &Core, row: &SettingsRow) -> Result<(), String> {
    let r = row.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR IGNORE INTO calendar (device, soon, levels, hidden_since) VALUES (?1, ?2, ?3, ?4)",
                    params![r.device, r.soon, r.levels, r.hidden_since],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}

/// A calendar of `calsync` that this home's settings hold, as one linked
/// before: a home calendar at `full`. For tests that announce one with no
/// set-up conversation.
#[cfg(test)]
pub(crate) async fn known(core: &Core, id: &str) {
    let id = id.to_owned();
    let r = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR IGNORE INTO calendar (device, soon) VALUES (?1, ?2)",
                    params![id, i64::from(icalendar::SOON.1)],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await;
    assert!(r.is_ok(), "{r:?}");
}

/// Whether a device is a calendar of `calsync`.
fn of_sync(core: &Core, id: &str) -> bool {
    lock(&core.model)
        .devices
        .get(id)
        .is_some_and(|d| d.module == SYNC_MODULE)
}

/// A calendar just linked whose account says it owns it: others see it as
/// a newly linked calendar of its owner's, a personal one at the home's
/// personal level (busy) and a home one whole. One shared with the account
/// stays seen by its linker alone.
async fn settle_linked(core: &Arc<Core>, id: &str, l: Linking, own: bool) {
    if !own {
        return;
    }
    let id2 = id.to_owned();
    let ok = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE calendar SET levels = NULL WHERE device = ?1",
                    params![id2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await;
    if ok.is_err() {
        return;
    }
    let (sharing, home) = {
        let mut c = lock(&core.calendars);
        let personal = c
            .personal_level
            .get(&c.cals.get(id).map(|x| x.home.clone()).unwrap_or_default())
            .copied()
            .unwrap_or(Level::Busy);
        let Some(x) = c.cals.get_mut(id) else { return };
        let mut s = (*x.sharing).clone();
        s.levels = match l.owner {
            Owner::Home => Levels::all(Level::Full),
            Owner::Person(_) => Levels::all(personal),
        };
        x.sharing = Arc::new(s);
        (x.sharing.clone(), x.home.clone())
    };
    share(core, id, &sharing);
    list_changed(core, &home, id);
    core.device_changed(id);
    crate::automation::calendar::calendars_changed(core, &home, &[id.to_owned()]);
}

/// What undoes the removal of an event, by its token.
#[derive(Debug, Clone)]
pub struct Undo {
    pub token: String,
    pub calendar: String,
    pub until: i64,
    pub removed: edit::Removed,
}

/// A row of `calendar_synced` as read at start: calendar, event, people,
/// colour and the marks.
type MarkRow = (String, String, Option<String>, Option<String>, cal::Marks);

/// The people, colour, icon, star and lists of one synced event, as the
/// core keeps them, and where its place is when a person found it on the
/// map.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncedMark {
    pub people: Vec<String>,
    pub colour: Option<String>,
    pub place: Option<places::Found>,
    /// Its icon, star and linked lists.
    pub marks: cal::Marks,
}

impl Calendars {
    /// Keeps what undoes a removal; answers its token.
    pub fn keep(&mut self, calendar: &str, removed: edit::Removed, now: i64) -> String {
        self.undos.retain(|u| u.until > now);
        while self.undos.len() >= MAX_UNDOS {
            self.undos.pop_front();
        }
        let token = homesm_base::ids::new("un_");
        self.undos.push_back(Undo {
            token: token.clone(),
            calendar: calendar.to_owned(),
            until: now + UNDO_FOR,
            removed,
        });
        token
    }

    /// What undoes a removal from this calendar, while it is kept; taken.
    pub fn take(&mut self, calendar: &str, token: &str, now: i64) -> Option<edit::Removed> {
        self.undos.retain(|u| u.until > now);
        let i = self
            .undos
            .iter()
            .position(|u| u.token == token && u.calendar == calendar)?;
        self.undos.remove(i).map(|u| u.removed)
    }

    /// A synced calendar's occurrence as the index holds it: the people
    /// someone set for its event, else the owners of the module's own
    /// accounts among its attendees with the calendar's own people; the
    /// colour someone set over the provider's.
    pub fn synced_occurrence(&self, id: &str, mut o: CalendarOccurrence) -> Occurrence {
        let cal_people: &[String] = self.cals.get(id).map_or(&[], |c| c.sharing.people.as_slice());
        let mark = self.synced.get(id).and_then(|m| m.get(&o.event));
        let people = match mark.filter(|m| !m.people.is_empty()) {
            Some(m) => m.people.clone(),
            None => {
                let mut p: Vec<String> = cal_people.to_vec();
                for acc in &o.attendees {
                    for c in self.cals.values() {
                        if c.sync.as_ref().is_some_and(|s| s.account.id == *acc)
                            && let Some(owner) = c.sharing.owner.person()
                            && !p.iter().any(|x| x == owner)
                            && p.len() < MAX_PEOPLE
                        {
                            p.push(owner.to_owned());
                        }
                    }
                }
                p
            }
        };
        if let Some(c) = mark.and_then(|m| m.colour.clone()) {
            o.colour = Some(c);
        }
        Occurrence {
            calendar: id.to_owned(),
            occurrence: o,
            people,
            marks: mark.map(|m| m.marks.clone()).unwrap_or_default(),
            created_by: None,
            place_zone: mark.and_then(|m| m.place.as_ref()).and_then(|f| f.zone.clone()),
            place_point: mark.and_then(|m| m.place.as_ref()).map(|f| f.point),
            end_zone: None,
        }
    }
}

// ------------------------------------------------------------------ settings

/// What the `calendar` table keeps of a calendar.
#[derive(Debug, Clone, Default)]
pub(crate) struct SettingsRow {
    pub device: String,
    pub soon: i64,
    pub owner: Option<String>,
    pub people: Option<String>,
    pub every: Option<i64>,
    pub colour: Option<String>,
    pub levels: Option<String>,
    pub grants: Option<String>,
    pub mark: Option<String>,
    pub trusted: bool,
    pub edit: bool,
    pub shares: Option<String>,
    pub hidden_since: Option<i64>,
}

pub(crate) fn settings_rows(conn: &rusqlite::Connection) -> Result<Vec<SettingsRow>, String> {
    let mut st = conn
        .prepare(
            "SELECT device, soon, owner, people, every, colour, levels, grants, mark, trusted, edit, shares, hidden_since
             FROM calendar",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            Ok(SettingsRow {
                device: r.get(0)?,
                soon: r.get(1)?,
                owner: r.get(2)?,
                people: r.get(3)?,
                every: r.get(4)?,
                colour: r.get(5)?,
                levels: r.get(6)?,
                grants: r.get(7)?,
                mark: r.get(8)?,
                trusted: r.get::<_, i64>(9)? != 0,
                edit: r.get::<_, i64>(10)? != 0,
                shares: r.get(11)?,
                hidden_since: r.get(12)?,
            })
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(rows)
}

/// The sharing a settings row says, with a home's `personal_level` for a
/// personal calendar that has no levels of its own yet.
fn sharing_of(row: &SettingsRow, personal: Level) -> Sharing {
    let owner = Owner::parse(row.owner.as_deref());
    let levels = row
        .levels
        .as_deref()
        .and_then(|t| serde_json::from_str::<Json>(t).ok())
        .and_then(|v| Levels::from_json(&v))
        .unwrap_or_else(|| match owner {
            Owner::Home => Levels::all(Level::Full),
            Owner::Person(_) => Levels::all(personal),
        });
    let shares: Json = row
        .shares
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(Json::Null);
    let flag = |k: &str| shares.get(k).and_then(Json::as_bool).unwrap_or(false);
    Sharing {
        owner,
        people: row
            .people
            .as_deref()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default(),
        levels,
        grants: row
            .grants
            .as_deref()
            .and_then(|t| serde_json::from_str::<Json>(t).ok())
            .and_then(|v| cal::Grants::from_json(&v))
            .unwrap_or_default(),
        ai: flag("ai"),
        speakers: flag("speakers"),
        package: flag("package"),
        trusted: row.trusted,
        hidden: row.hidden_since.is_some(),
    }
}

/// Whether the core makes a device's calendar values: a calendar kept in
/// HomeSM, or one `calsync` syncs.
pub fn core_made(module: &str) -> bool {
    module == MODULE || module == SYNC_MODULE
}

/// A calendar's settings as the core holds them: its row's, else the
/// defaults (a home calendar at `full`).
fn cal_of(core: &Core, device: &str, row: Option<&SettingsRow>) -> Option<Cal> {
    let (home, module) = {
        let m = lock(&core.model);
        let d = m.devices.get(device)?;
        if !core_made(&d.module) {
            return None;
        }
        (d.home.clone(), d.module.clone())
    };
    let personal = lock(&core.calendars)
        .personal_level
        .get(&home)
        .copied()
        .unwrap_or(Level::Busy);
    let default = SettingsRow {
        device: device.to_owned(),
        soon: i64::from(icalendar::SOON.1),
        ..SettingsRow::default()
    };
    let row = row.unwrap_or(&default);
    Some(Cal {
        home,
        module,
        soon: row.soon.clamp(0, i64::from(icalendar::SOON.0)) as u32,
        sharing: Arc::new(sharing_of(row, personal)),
        colour: row.colour.clone(),
        mark: row.mark.clone().filter(|m| m != "none"),
        edit: row.edit,
        every: row.every.map(|e| e.clamp(5, 60) as u32),
        hidden_since: row.hidden_since,
        events: 0,
        sync: None,
        version: 0,
        fired_to: now_ms(),
    })
}

/// Puts a calendar's sharing where every right check reads it.
fn share(core: &Core, device: &str, sharing: &Arc<Sharing>) {
    lock(&core.model)
        .calendars
        .insert(device.to_owned(), sharing.clone());
}

// ------------------------------------------------------------------ the index

/// The window a home's index holds now: from the start of the day before
/// its today to 37 days after it.
fn window(tz: &TimeZone, now: i64) -> (i64, i64) {
    let today = tz.local_day(now);
    (
        tz.at_day_time(today, 0) - cal::BACK,
        tz.at_day_time(today, 0) + cal::AHEAD,
    )
}

/// The local days of a home's holiday areas from `from` to `to` that a
/// holiday-aware repeat may leave out: the weekend, days off, and school
/// holidays.
#[derive(Default)]
pub(crate) struct Skips {
    weekend: HashSet<i64>,
    off: HashSet<i64>,
    school: HashSet<i64>,
}

impl Skips {
    pub(crate) fn of(core: &Core, home: &str, from: i64, to: i64) -> Skips {
        let mut s = Skips::default();
        // The layer counts in the home's dates.
        let tz = core.home_time_zone(home);
        let (a, b) = (tz.local_day(from) - 1, tz.local_day(to) + 1);
        let area = core.holidays.area_of(home, None, &tz.name);
        s.weekend = (a..=b)
            .filter(|day| match &area {
                Some(area) => core.holidays.store.is_weekend(area, *day),
                None => matches!(homesm_base::time::weekday(*day), 0 | 6),
            })
            .collect();
        for (_, d) in crate::holidays::layer(core, home, None, a, b) {
            if d.kind == homesm_holidays::Kind::School {
                s.school.insert(d.date);
            } else if d.off && d.part.is_none() {
                s.off.insert(d.date);
            }
        }
        // The school holidays of the home's areas.
        for p in crate::holidays::school_periods(core, home, None, a, b) {
            for d in p.from.max(a)..=p.until.min(b) {
                s.school.insert(d);
            }
        }
        s
    }
    /// Whether a repeat with this `repeat_skip` leaves a local day out.
    pub(crate) fn skips(&self, how: Option<&str>, day: i64) -> bool {
        match how {
            Some("workdays_only") => self.weekend.contains(&day) || self.off.contains(&day),
            Some("skip_public_holidays") => self.off.contains(&day),
            // Schools are closed on public holidays too.
            Some("skip_school_holidays") => self.school.contains(&day) || self.off.contains(&day),
            _ => false,
        }
    }
}

/// The zone an event's times are in: its own, else the home's.
pub(crate) fn zone_of(e: &kept::Event, home: &TimeZone, cache: &mut HashMap<String, TimeZone>) -> TimeZone {
    match e.zone.as_deref() {
        None => home.clone(),
        Some(z) if z == home.name => home.clone(),
        Some(z) => {
            if let Some(t) = cache.get(z) {
                return t.clone();
            }
            let t = TimeZone::named(z).unwrap_or_else(|| home.clone());
            if cache.len() < 32 {
                cache.insert(z.to_owned(), t.clone());
            }
            t
        }
    }
}

/// An occurrence id: the event's, or its id, `~` and its original start.
pub fn occurrence_id(event: &str, of: When, repeats: bool) -> String {
    if repeats {
        format!("{event}~{}", kept::rid(of))
    } else {
        event.to_owned()
    }
}

/// The occurrences of rows from `from` to `to`, worked out from their
/// fields; the second number is how many a budget or a rule this reader
/// does not expand left out.
pub(crate) fn expand_rows(
    rows: &[store::Row],
    calendar_people: &[String],
    home_tz: &TimeZone,
    skips: &Skips,
    from: i64,
    to: i64,
) -> (Vec<Occurrence>, u32) {
    let mut out = Vec::new();
    let mut left = 0u32;
    let mut budget = MAX_STEPS;
    let mut zones = HashMap::new();
    for r in rows {
        let e = &r.event;
        let tz = zone_of(e, home_tz, &mut zones);
        let how = r.repeat_skip.as_deref();
        let x = expand::occurrences(e, &tz, from, to, &|d| skips.skips(how, d), &mut budget);
        if x.cut || x.unexpanded {
            left += 1;
        }
        let repeats = e.repeat.is_some() && !x.unexpanded;
        for o in x.list {
            let over = o.over.and_then(|i| e.overrides.get(i));
            let mut c = CalendarOccurrence::new(
                occurrence_id(&e.uid, o.of, repeats),
                e.uid.clone(),
                o.start,
                o.end,
            )
            .uid(e.uid.clone())
            .all_day(o.all_day)
            .zone(e.zone.clone())
            .title(
                over.and_then(|v| v.title.clone())
                    .unwrap_or_else(|| e.title.clone()),
            )
            .place(over.and_then(|v| v.place.clone()).or_else(|| e.place.clone()))
            .tags(e.tags.clone())
            .status(over.and_then(|v| v.status.clone()).or_else(|| e.status.clone()))
            .busy((!e.busy).then_some(false))
            .private(e.private)
            .meeting(e.meeting())
            .repeats(repeats)
            .changed(over.is_some())
            .reminders(e.reminders.clone())
            .colour(r.colour.clone())
            .origin(r.origin.clone());
            if c.status.as_deref() == Some("confirmed") {
                c.status = None;
            }
            out.push(Occurrence {
                calendar: r.calendar.clone(),
                occurrence: c,
                people: if r.people.is_empty() {
                    calendar_people.to_vec()
                } else {
                    r.people.clone()
                },
                marks: r.marks.clone(),
                created_by: r.created_by.clone(),
                place_zone: r.place_zone.clone(),
                place_point: e.point.filter(|_| over.is_none_or(|v| v.place.is_none())),
                end_zone: e.end_zone.clone(),
            });
        }
    }
    (out, left)
}

/// Works a calendar kept in HomeSM out again in its home's index, from
/// `home.db`; answers what its caps or expansion left out.
pub async fn rebuild(core: &Arc<Core>, id: &str) -> u32 {
    let Some((home, people)) = lock(&core.calendars)
        .cals
        .get(id)
        .filter(|c| c.kept())
        .map(|c| (c.home.clone(), c.sharing.people.clone()))
    else {
        return 0;
    };
    let tz = core.home_time_zone(&home);
    let (from, to) = window(&tz, now_ms());
    let id2 = id.to_owned();
    let (rows, count) = core
        .db
        .call(move |dbs| {
            let rows = store::of_calendar(&dbs.home, &id2, Some((from, to)), false)?;
            Ok((rows, store::count(&dbs.home, &id2)))
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("calendar {id}: {e}");
            (Vec::new(), 0)
        });
    let skips = Skips::of(core, &home, from, to);
    let (list, left) = expand_rows(&rows, &people, &tz, &skips, from, to);
    let mut c = lock(&core.calendars);
    if let Some(x) = c.cals.get_mut(id) {
        x.events = count;
    }
    let h = c.index.entry(home).or_default();
    if h.to <= h.from {
        h.from = from;
        h.to = to;
    }
    h.set_calendar(id, list, left)
}

/// The calendar's occurrences changed: its values now, its timer anew,
/// the pages that show that range read it again, and the home's rules plan
/// their moments again (which fires nothing by itself).
pub fn changed(core: &Arc<Core>, id: &str, from: i64, to: i64) {
    crate::chat::events::changed(core, id);
    let next = publish(core, id, now_ms());
    lock(&core.calendars_touched).ids.insert(id.to_owned(), next);
    core.calendars_wake.notify_one();
    let home = lock(&core.calendars).cals.get(id).map(|c| c.home.clone());
    if let Some(home) = home {
        core.bus.send(
            Topic::Calendar {
                home: home.clone(),
                calendars: vec![id.to_owned()],
            },
            json!({ "calendars": [id], "from": format_rfc3339(from), "to": format_rfc3339(to) }),
        );
        crate::automation::calendar::calendars_changed(core, &home, &[id.to_owned()]);
    }
}

/// The calendars themselves changed (one added, its settings, its level):
/// each page reads them again.
pub fn list_changed(core: &Arc<Core>, home: &str, id: &str) {
    core.bus.send(
        Topic::Calendar {
            home: home.to_owned(),
            calendars: vec![id.to_owned()],
        },
        json!({ "calendars": [id], "list": true }),
    );
}

// ------------------------------------------------------------------ start and stop

/// A calendar kept in HomeSM as its module's device: one part with the
/// capability `calendar` and the features `write`, `change` and `track`.
pub(crate) fn device_info(mid: &str, name: Option<&str>) -> proto::Device {
    proto::Device::new(
        mid.to_owned(),
        vec![proto::Identifier::new("vendor", format!("calendar:{mid}"))],
        proto::Availability::Online,
        vec![proto::Part::new(
            PART,
            vec![proto::PartCapability::new(CAP).with_features(&["write", "change", "track"])],
        )],
    )
    .maker("homesm")
    .model("Calendar")
    .kind("calendar")
    .suggested_name(name)
}

/// Reads every calendar's settings, fills each home's index, gives each
/// calendar its values and starts the task that sends its events.
pub async fn start(core: &Arc<Core>) {
    let (rows, levels, marks) = core
        .db
        .call(|dbs| {
            let rows = settings_rows(&dbs.home)?;
            let mut st = dbs
                .home
                .prepare("SELECT home, doc FROM calendar_settings")
                .map_err(|e| e.to_string())?;
            let levels: Vec<(String, String)> = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            let mut st = dbs
                .home
                .prepare("SELECT calendar, event, people, colour, icon, star, lists FROM calendar_synced")
                .map_err(|e| e.to_string())?;
            let marks: Vec<MarkRow> = st
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        cal::Marks {
                            icon: r.get(4)?,
                            star: r.get::<_, i64>(5)? != 0,
                            lists: r
                                .get::<_, Option<String>>(6)?
                                .and_then(|t| serde_json::from_str(&t).ok())
                                .unwrap_or_default(),
                        },
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            let found = places::found(&dbs.home)?;
            Ok((rows, levels, (marks, found)))
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("reading the calendars: {e}");
            (Vec::new(), Vec::new(), (Vec::new(), Vec::new()))
        });
    {
        let mut c = lock(&core.calendars);
        let (synced, found) = marks;
        for (cal, event, people, colour, marks) in synced {
            let people: Vec<String> = people
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            c.synced.entry(cal).or_default().insert(
                event,
                SyncedMark {
                    people,
                    colour,
                    place: None,
                    marks,
                },
            );
        }
        for (cal, event, place) in found {
            if let Some(m) = c.synced.get_mut(&cal).and_then(|x| x.get_mut(&event)) {
                m.place = Some(place);
            }
        }
        for (home, doc) in levels {
            if let Some(l) = serde_json::from_str::<Json>(&doc).ok().and_then(|v| {
                v.get("personal_level")
                    .and_then(Json::as_str)
                    .and_then(Level::parse)
            }) {
                c.personal_level.insert(home, l);
            }
        }
    }
    // The app passwords and feeds, from secrets.db.
    let (pws, feeds_kept) = core
        .db
        .call(|dbs| Ok((passwords::load(&dbs.secrets)?, feeds::load(&dbs.secrets)?)))
        .await
        .unwrap_or_else(|e: String| {
            tracing::warn!("reading the calendar passwords and feeds: {e}");
            (Vec::new(), Vec::new())
        });
    {
        let mut c = lock(&core.calendars);
        c.passwords = pws.into_iter().map(|p| (p.login.clone(), p)).collect();
        c.feeds = feeds_kept.into_iter().map(|f| (f.calendar.clone(), f)).collect();
    }
    let mut by_device: HashMap<String, SettingsRow> =
        rows.into_iter().map(|r| (r.device.clone(), r)).collect();
    // A calendar of `calsync` kept as a device with no settings (the core
    // stopped before it kept them): nobody's, as `adopt` holds one.
    let orphans: Vec<String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == SYNC_MODULE && !by_device.contains_key(&d.id))
        .map(|d| d.id.clone())
        .collect();
    for id in orphans {
        let r = orphan_row(&id, now_ms());
        if keep_orphan(core, &r).await.is_ok() {
            by_device.insert(id, r);
        }
    }
    // Calendars from before take commands: their part declares the features.
    let kept: Vec<proto::Device> = lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == MODULE)
        .map(|d| device_info(&d.module_device, None))
        .collect();
    if !kept.is_empty() {
        core.module_devices(MODULE, kept, false);
    }
    let ids: Vec<String> = lock(&core.model)
        .devices
        .values()
        .filter(|d| core_made(&d.module))
        .map(|d| d.id.clone())
        .collect();
    for id in &ids {
        if let Some(c) = cal_of(core, id, by_device.get(id)) {
            share(core, id, &c.sharing);
            lock(&core.calendars).cals.insert(id.clone(), c);
        }
    }
    let now = now_ms();
    for id in &ids {
        rebuild(core, id).await;
    }
    for id in &ids {
        publish(core, id, now);
    }
    // What follows the index: the schedules from calendars worked out at
    // once (a hub that was down at 08:00 still heats the office), the
    // reminders planned, the holiday's event read for its title.
    let homes: std::collections::BTreeSet<String> = lock(&core.calendars)
        .cals
        .values()
        .map(|c| c.home.clone())
        .collect();
    for home in homes {
        crate::calendar_rules::changed(core, &home);
    }
    let core2 = core.clone();
    tokio::spawn(async move { run(core2).await });
    // A calsync with no calendar stops a while after the start.
    handover::start(core);
}

/// A calendar device that appeared (added in HomeSM, or by `calsync`):
/// the core holds its settings from now on.
pub async fn adopt(core: &Arc<Core>, id: &str) {
    if lock(&core.calendars).cals.contains_key(id) {
        return;
    }
    let id2 = id.to_owned();
    let mut row = core
        .db
        .call(move |dbs| Ok(settings_rows(&dbs.home)?.into_iter().find(|r| r.device == id2)))
        .await
        .ok()
        .flatten();
    if row.is_none()
        && let Some(r) = linked_row(core, id)
    {
        // A calendar a person just linked: its owner and levels are kept
        // before anyone reads it.
        let r2 = r.clone();
        let kept = core
            .db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "INSERT OR IGNORE INTO calendar (device, soon, owner, levels) VALUES (?1, ?2, ?3, ?4)",
                        params![r2.device, r2.soon, r2.owner, r2.levels],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await;
        if kept.is_err() {
            lock(&core.calendars).linked.remove(id);
            return;
        }
        row = Some(r);
    }
    if row.is_none() && of_sync(core, id) {
        // Neither this home's settings nor a conversation name it.
        let r = orphan_row(id, now_ms());
        if let Err(e) = keep_orphan(core, &r).await {
            tracing::warn!(calendar = %id, "keeping a calendar this home does not know: {e}");
            return;
        }
        tracing::info!(calendar = %id, "calsync holds a calendar this home's settings do not: hidden for the administrators");
        row = Some(r);
    }
    if let Some(c) = cal_of(core, id, row.as_ref()) {
        share(core, id, &c.sharing);
        let home = c.home.clone();
        lock(&core.calendars).cals.insert(id.to_owned(), c);
        rebuild(core, id).await;
        publish(core, id, now_ms());
        list_changed(core, &home, id);
        // A synced calendar's module learns its home's zone, whose
        // midnights the index follows, as soon as the core holds it.
        synced::configure(core, id).await;
    }
}

/// A calendar's device was removed: its events go too, and its settings.
pub fn forget(core: &Arc<Core>, id: &str) {
    let gone = {
        let mut c = lock(&core.calendars);
        c.synced.remove(id);
        let gone = c.cals.remove(id);
        if let Some(g) = &gone
            && let Some(h) = c.index.get_mut(&g.home)
        {
            h.remove_calendar(id);
        }
        gone
    };
    lock(&core.model).calendars.remove(id);
    crate::chat::events::changed(core, id);
    if let Some(g) = gone {
        let id2 = id.to_owned();
        let kept = g.kept();
        core.db.post(move |dbs| {
            if kept {
                let _ = dbs
                    .home
                    .execute("DELETE FROM calendar_event WHERE calendar = ?1", params![id2]);
                let _ = dbs
                    .home
                    .execute("DELETE FROM calendar_tombstone WHERE calendar = ?1", params![id2]);
                let _ = dbs
                    .home
                    .execute("DELETE FROM calendar_place WHERE calendar = ?1", params![id2]);
            } else {
                let _ = dbs
                    .home
                    .execute("DELETE FROM calendar_synced WHERE calendar = ?1", params![id2]);
            }
            let _ = dbs
                .home
                .execute("DELETE FROM calendar WHERE device = ?1", params![id2]);
        });
        core.bus.send(
            Topic::Calendar {
                home: g.home.clone(),
                calendars: Vec::new(),
            },
            json!({ "calendars": [id], "list": true }),
        );
        // The rules that read it plan again, and the day types it marked.
        crate::automation::calendar::calendars_changed(core, &g.home, &[id.to_owned()]);
        crate::automation::calendar::day_types_changed(core, &[g.home]);
    }
}

/// A list's device was removed: no event links it any more, in HomeSM's own
/// calendars (`calendar_event.lists`) or in the core's marks of synced
/// events (`calendar_synced.lists`), in memory and in the index; the pages
/// read those calendars again.
pub fn list_gone(core: &Arc<Core>, list: &str) {
    let synced: Vec<String> = {
        let mut c = lock(&core.calendars);
        let mut touched: Vec<(String, String)> = Vec::new();
        for (cal, events) in c.synced.iter_mut() {
            for (ev, m) in events.iter_mut() {
                if m.marks.lists.iter().any(|l| l == list) {
                    m.marks.lists.retain(|l| l != list);
                    touched.push((cal.clone(), ev.clone()));
                }
            }
        }
        let mut cals: Vec<String> = Vec::new();
        for (cal, ev) in &touched {
            let Some(home) = c.cals.get(cal).map(|x| x.home.clone()) else {
                continue;
            };
            let occs: Vec<proto::CalendarOccurrence> = c
                .index
                .get(&home)
                .map(|h| {
                    h.of_calendar(cal)
                        .filter(|o| o.occurrence.event == *ev)
                        .map(|o| o.occurrence)
                        .collect()
                })
                .unwrap_or_default();
            let fresh: Vec<cal::Occurrence> = occs.into_iter().map(|o| c.synced_occurrence(cal, o)).collect();
            if let Some(h) = c.index.get_mut(&home) {
                h.change(cal, fresh, &[]);
            }
            if !cals.contains(cal) {
                cals.push(cal.clone());
            }
        }
        cals
    };
    let (core2, list2) = (core.clone(), list.to_owned());
    tokio::spawn(async move {
        let kept = core2
            .db
            .call(move |dbs| store::unlink_list(&dbs.home, &list2))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("a removed list's links: {e}");
                Vec::new()
            });
        for id in &kept {
            rebuild(&core2, id).await;
        }
        let now = now_ms();
        for id in kept.iter().chain(synced.iter()) {
            changed(&core2, id, now - DAY, now + 400 * DAY);
        }
    });
}

/// A calendar of `calsync` went: when it was its last, `calsync` stops a
/// while later.
pub fn gone(core: &Arc<Core>, module: &str) {
    handover::device_gone(core, module);
}

/// A calendar's settings changed in `home.db`: the core reads them again,
/// every right check sees its sharing, its index and values follow, and
/// the pages read the calendars again.
pub async fn reload(core: &Arc<Core>, id: &str) {
    let id2 = id.to_owned();
    let row = core
        .db
        .call(move |dbs| Ok(settings_rows(&dbs.home)?.into_iter().find(|r| r.device == id2)))
        .await
        .ok()
        .flatten();
    let Some(mut fresh) = cal_of(core, id, row.as_ref()) else {
        return;
    };
    let home = fresh.home.clone();
    {
        let mut c = lock(&core.calendars);
        if let Some(old) = c.cals.get(id) {
            fresh.events = old.events;
            fresh.sync = old.sync.clone();
            fresh.version = old.version;
            fresh.fired_to = old.fired_to;
        }
        c.cals.insert(id.to_owned(), fresh.clone());
    }
    share(core, id, &fresh.sharing);
    rebuild(core, id).await;
    publish(core, id, now_ms());
    list_changed(core, &home, id);
    core.device_changed(id);
    // Its levels, mark or trust: what rules read of it, and the day types.
    crate::automation::calendar::calendars_changed(core, &home, &[id.to_owned()]);
    crate::automation::calendar::day_types_changed(core, std::slice::from_ref(&home));
}

/// A calendar's settings as a version in the record of changes
/// (`calendar.changed`, the change schema's `calendar`), the same settings
/// always written the same: its owner, the flags of what a personal
/// calendar shares (false unless set), and its colour, people, levels,
/// grants and interval only when it has them of its own, so that an undo
/// knows what to put back ([`crate::changes`]).
pub fn snap(conn: &rusqlite::Connection, id: &str) -> Option<Json> {
    let r = settings_rows(conn).ok()?.into_iter().find(|r| r.device == id)?;
    let parse = |t: &Option<String>| t.as_deref().and_then(|t| serde_json::from_str::<Json>(t).ok());
    let mut v = json!({ "format": 1, "soon": r.soon });
    v["owner"] = json!(Owner::parse(r.owner.as_deref()).as_str());
    if let Some(c) = &r.colour {
        v["colour"] = json!(c);
    }
    if let Some(p) = parse(&r.people).filter(|p| p.as_array().is_some_and(|a| !a.is_empty())) {
        v["people"] = p;
    }
    if let Some(l) = parse(&r.levels) {
        v["levels"] = l;
    }
    if let Some(g) = parse(&r.grants).filter(|g| cal::Grants::from_json(g).is_some_and(|g| !g.is_empty())) {
        v["grants"] = g;
    }
    v["mark"] = json!(r.mark.as_deref().unwrap_or("none"));
    v["trusted"] = json!(r.trusted);
    v["edit"] = json!(r.edit);
    if let Some(e) = r.every {
        v["every"] = json!(e);
    }
    let shares = parse(&r.shares).unwrap_or(Json::Null);
    for k in ["ai", "speakers", "package"] {
        v[k] = json!(shares.get(k).and_then(Json::as_bool).unwrap_or(false));
    }
    Some(v)
}

/// [`snap`] through the core's writer.
pub async fn snap_settings(core: &Core, id: &str) -> Option<Json> {
    let id2 = id.to_owned();
    core.db
        .call(move |dbs| Ok(snap(&dbs.home, &id2)))
        .await
        .ok()
        .flatten()
}

/// A home's calendar settings as a version (`calendar_settings.changed`).
pub fn snap_home_settings(conn: &rusqlite::Connection, home: &str) -> Option<Json> {
    let doc: String = conn
        .query_row(
            "SELECT doc FROM calendar_settings WHERE home = ?1",
            params![home],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&doc).ok()
}

// ------------------------------------------------------------------ what a module sends

/// `calendar.horizon` from a module: its calendar's part of the index. A
/// version skipped, or a set that does not start full after a restart,
/// reads the whole horizon again with `calendar.range`.
pub fn on_horizon(core: &Arc<Core>, module: &str, h: proto::CalendarHorizon) {
    let Some(id) = lock(&core.model).device_id_for(module, &h.calendar).cloned() else {
        return;
    };
    let home = {
        let c = lock(&core.calendars);
        let Some(x) = c.cals.get(&id) else {
            drop(c);
            // A calendar the core did not hold yet: its whole horizon is read.
            let core2 = core.clone();
            let (module, mid) = (module.to_owned(), h.calendar.clone());
            tokio::spawn(async move {
                adopt(&core2, &id).await;
                read_horizon(&core2, &module, &id, &mid).await;
            });
            return;
        };
        x.home.clone()
    };
    let (from, to) = window(&core.home_time_zone(&home), now_ms());
    let list: Vec<Occurrence> = {
        let c = lock(&core.calendars);
        h.upsert
            .into_iter()
            .take(proto::MAX_HORIZON_ITEMS)
            .map(|o| c.synced_occurrence(&id, o))
            .collect()
    };
    // Copies of HomeSM events: a change made in one goes to its original.
    copies::on_horizon(core, &id, &list, h.full);
    let skipped = {
        let mut c = lock(&core.calendars);
        let Some(x) = c.cals.get_mut(&id) else { return };
        let skipped = !h.full && x.version != 0 && h.version != x.version + 1;
        x.version = h.version;
        let idx = c.index.entry(home).or_default();
        if idx.to <= idx.from {
            idx.from = from;
            idx.to = to;
        }
        if h.full {
            // The first message of a full set starts the calendar anew.
            idx.set_calendar(&id, list, h.left_out.unwrap_or(0));
        } else {
            idx.change(&id, list, &h.remove);
        }
        skipped
    };
    if skipped {
        tracing::info!(calendar = %id, "calendar.horizon skipped a version: the horizon is read again");
        let core2 = core.clone();
        let (module, mid) = (module.to_owned(), h.calendar.clone());
        tokio::spawn(async move { read_horizon(&core2, &module, &id, &mid).await });
        return;
    }
    if !h.more {
        changed(core, &id, h.from, h.to);
    }
}

/// Reads a synced calendar's whole horizon with `calendar.range`, page by
/// page, into the index.
pub(crate) async fn read_horizon(core: &Arc<Core>, module: &str, id: &str, mid: &str) {
    let Some(home) = lock(&core.calendars).cals.get(id).map(|c| c.home.clone()) else {
        return;
    };
    let tz = core.home_time_zone(&home);
    let (from, to) = window(&tz, now_ms());
    let Some((list, version)) = range_of(core, module, mid, from, to, cal::PER_CALENDAR as u32).await else {
        return;
    };
    {
        let mut c = lock(&core.calendars);
        if let Some(x) = c.cals.get_mut(id) {
            x.version = version.unwrap_or(x.version);
        }
        let list = list.into_iter().map(|o| c.synced_occurrence(id, o)).collect();
        let idx = c.index.entry(home).or_default();
        if idx.to <= idx.from {
            idx.from = from;
            idx.to = to;
        }
        idx.set_calendar(id, list, 0);
    }
    changed(core, id, from, to);
}

/// A page after page of `calendar.range` in mode `items`, at most `max`
/// occurrences; with the version of the last page.
pub(crate) async fn range_of(
    core: &Arc<Core>,
    module: &str,
    mid: &str,
    from: i64,
    to: i64,
    max: u32,
) -> Option<(Vec<CalendarOccurrence>, Option<u64>)> {
    let mut out = Vec::new();
    let mut start = 0u32;
    let mut version = None;
    while (out.len() as u32) < max {
        let p = proto::CalendarRangeParams::new(mid, from, to, proto::RangeMode::Items)
            .start(start)
            .count_of(Some((max - out.len() as u32).min(proto::MAX_RANGE_COUNT)));
        let ans = core
            .host
            .call(
                module,
                proto::method::CALENDAR_RANGE,
                serde_json::to_value(&p).ok()?,
                5_000,
            )
            .await
            .ok()?;
        let page: proto::CalendarPage = serde_json::from_value(ans).ok()?;
        let n = page.items.len() as u32;
        version = page.version.or(version);
        out.extend(page.items);
        start += n;
        if n == 0 || start >= page.total {
            break;
        }
    }
    Some((out, version))
}

fn module_name(core: &Core, id: &str) -> String {
    lock(&core.model)
        .devices
        .get(id)
        .map(|d| d.module.clone())
        .unwrap_or_default()
}

/// `calendar.state` from a module: how a synced calendar stands.
pub fn on_state(core: &Arc<Core>, module: &str, s: proto::CalendarState) {
    let Some(id) = lock(&core.model).device_id_for(module, &s.calendar).cloned() else {
        return;
    };
    if !lock(&core.calendars).cals.contains_key(&id) {
        let core2 = core.clone();
        tokio::spawn(async move {
            adopt(&core2, &id).await;
            on_state(&core2, &module_name(&core2, &id), s);
        });
        return;
    }
    let linked = lock(&core.calendars).linked.remove(&id);
    if let Some(l) = linked {
        let (core2, id2, own) = (core.clone(), id.clone(), s.account.own);
        tokio::spawn(async move { settle_linked(&core2, &id2, l, own).await });
    }
    let (home, signed_out) = {
        let mut c = lock(&core.calendars);
        let Some(x) = c.cals.get_mut(&id) else { return };
        x.events = s.objects.unwrap_or(0) as usize;
        let was = x.sync.as_ref().map(|y| y.state);
        let now_out = s.state == proto::SyncState::SignInAgain
            && was.is_some_and(|w| w != proto::SyncState::SignInAgain);
        x.sync = Some(s);
        (x.home.clone(), now_out)
    };
    // A refused sign-in tells the calendar's owner once.
    if signed_out {
        synced::signed_out(core, &id);
    }
    list_changed(core, &home, &id);
}

// ------------------------------------------------------------------ values and events

/// The facts of an occurrence as a calendar event's data, beside its
/// title as `text` (capabilities.md): whole, for rules; [`log_data`] cuts
/// what the log and the topics carry.
pub(crate) fn facts(o: &Occurrence, text: &str) -> BTreeMap<String, Data> {
    let c = &o.occurrence;
    let mut d = BTreeMap::new();
    d.insert("text".to_owned(), Data::Text(text.to_owned()));
    d.insert("event".to_owned(), Data::Text(c.event.clone()));
    d.insert("occurrence".to_owned(), Data::Text(c.occurrence.clone()));
    d.insert("starts".to_owned(), Data::Text(format_rfc3339(c.starts)));
    d.insert("ends".to_owned(), Data::Text(format_rfc3339(c.ends)));
    d.insert("all_day".to_owned(), Data::Bool(c.all_day));
    if let Some(p) = &c.place {
        d.insert("place".to_owned(), Data::Text(p.clone()));
    }
    if !o.people.is_empty() {
        d.insert("people".to_owned(), Data::Text(o.people.join(",")));
    }
    if !c.tags.is_empty() {
        d.insert("tags".to_owned(), Data::Text(c.tags.join(",")));
    }
    d.insert("busy".to_owned(), Data::Bool(c.busy.unwrap_or(true)));
    d.insert("private".to_owned(), Data::Bool(c.private));
    d.insert("kind".to_owned(), Data::Text("event".to_owned()));
    if let Some(r) = c.origin.as_ref().and_then(|x| x.id.clone()) {
        d.insert("origin".to_owned(), Data::Text(r));
    }
    d
}

/// The facts of a calendar event's data the log, the values, history and
/// the topics may carry (api.md, "Owners, levels and rights": logs and
/// values): all of them for an item `full` for the whole household and not
/// private; else only its times and ids, with "(private event)" as its
/// text.
pub fn log_data(
    m: &crate::model::Model,
    device: &str,
    data: &BTreeMap<String, Data>,
) -> BTreeMap<String, Data> {
    let Some(s) = m.calendars.get(device) else {
        return data.clone();
    };
    let private = matches!(data.get("private"), Some(Data::Bool(true)));
    if !data.contains_key("text") || household_full(s, private) {
        return data.clone();
    }
    let mut out = BTreeMap::new();
    for (k, v) in data {
        if matches!(
            k.as_str(),
            "event"
                | "occurrence"
                | "starts"
                | "ends"
                | "all_day"
                | "busy"
                | "private"
                | "kind"
                | "op"
                | "reason"
        ) {
            out.insert(k.clone(), v.clone());
        }
    }
    out.insert("text".to_owned(), Data::Text(cal::PRIVATE_TEXT.to_owned()));
    out
}

/// Whether an item of a calendar is `full` for the whole household.
fn household_full(s: &Sharing, private: bool) -> bool {
    !private && !s.personal() && !s.hidden && s.levels.lowest() == Level::Full
}

/// A calendar command's arguments as the log keeps them: times and ids
/// only.
pub fn log_args(args: &Json) -> Json {
    let Some(o) = args.as_object() else {
        return args.clone();
    };
    Json::Object(
        o.iter()
            .filter(|(k, _)| {
                matches!(
                    k.as_str(),
                    "starts"
                        | "ends"
                        | "duration"
                        | "all_day"
                        | "at"
                        | "event"
                        | "occurrence"
                        | "scope"
                        | "copy_of"
                )
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

fn module_device(core: &Core, id: &str) -> Option<(String, String)> {
    lock(&core.model)
        .devices
        .get(id)
        .filter(|d| core_made(&d.module))
        .map(|d| (d.module.clone(), d.module_device.clone()))
}

/// Sends a calendar's values and the events that happened since it last
/// sent them (none more than five minutes late); answers when something
/// changes next.
pub fn publish(core: &Arc<Core>, id: &str, now: i64) -> Option<i64> {
    let (module, mid) = module_device(core, id)?;
    let (home, soon_ms, fired_to, sharing) = {
        let c = lock(&core.calendars);
        let x = c.cals.get(id)?;
        (
            x.home.clone(),
            i64::from(x.soon) * MINUTE,
            x.fired_to,
            x.sharing.clone(),
        )
    };
    let tz = core.home_time_zone(&home);
    let occs: Vec<Occurrence> = lock(&core.calendars)
        .index
        .get(&home)
        .map(|h| h.of_calendar(id).collect())
        .unwrap_or_default();
    // Values: titles as the log may carry them.
    let simple: Vec<icalendar::Occurrence> = occs
        .iter()
        .filter(|o| o.occurrence.status.as_deref() != Some("cancelled"))
        .map(|o| icalendar::Occurrence {
            start: o.occurrence.starts,
            end: o.occurrence.ends,
            title: cal::log_text(&cal::item_of(o, &sharing, None, false)),
            all_day: o.occurrence.all_day,
            id: None,
        })
        .collect();
    let readings: Vec<proto::Reading> = icalendar::values(&simple, now, &tz)
        .into_iter()
        .filter(|(v, d)| {
            lock(&core.model)
                .values
                .get(&(id.to_owned(), PART.to_owned(), CAP.to_owned(), (*v).to_owned()))
                .map(|x| &x.data)
                != Some(d)
        })
        .map(|(v, d)| {
            let q = if d.is_null() {
                Quality::Unknown
            } else {
                Quality::Fresh
            };
            proto::Reading::new(mid.clone(), PART, CAP, v, d)
                .quality(q)
                .at(now)
        })
        .collect();
    if !readings.is_empty() {
        core.module_readings(&module, readings);
    }
    // Events: each occurrence's moments, whole; a copy fires none.
    let mut moments: Vec<(i64, u8, &'static str, &Occurrence, Option<u32>)> = Vec::new();
    let within = |t: i64| t > fired_to && t <= now;
    for o in occs.iter().filter(|o| o.occurrence.copy_of.is_none()) {
        let c = &o.occurrence;
        if c.status.as_deref() == Some("cancelled") {
            continue;
        }
        if within(c.starts) {
            moments.push((c.starts, 1, "started", o, None));
        }
        if within(c.ends) {
            let rank = if c.ends == c.starts { 2 } else { 0 };
            moments.push((c.ends, rank, "ended", o, None));
        }
        if soon_ms > 0 && within(c.starts - soon_ms) {
            moments.push((c.starts - soon_ms, 3, "soon", o, None));
        }
        for m in &c.reminders {
            let t = c.starts - i64::from(*m) * MINUTE;
            if within(t) {
                moments.push((t, 4, "reminder", o, Some(*m)));
            }
        }
    }
    moments.sort_by_key(|m| (m.0, m.1));
    let events: Vec<proto::Event> = moments
        .into_iter()
        .filter(|(t, ..)| *t >= now - icalendar::LATE)
        .map(|(t, _, e, o, minutes)| {
            let mut data = facts(o, o.occurrence.title.as_deref().unwrap_or(""));
            if let Some(m) = minutes {
                data.insert("minutes".to_owned(), Data::Number(f64::from(m)));
            }
            proto::Event::new(mid.clone(), PART, CAP, e).data(data).at(t)
        })
        .collect();
    if !events.is_empty() {
        core.module_events(&module, events);
    }
    if let Some(x) = lock(&core.calendars).cals.get_mut(id) {
        x.fired_to = now;
    }
    let mut next = tz.at_day_time(tz.local_day(now) + 1, 0);
    for o in &occs {
        let c = &o.occurrence;
        let mut ts = vec![c.starts, c.ends];
        if soon_ms > 0 {
            ts.push(c.starts - soon_ms);
        }
        ts.extend(c.reminders.iter().map(|m| c.starts - i64::from(*m) * MINUTE));
        for t in ts {
            if t > now && t < next {
                next = t;
            }
        }
    }
    Some(next)
}

/// The stretch whose skipped days a holiday-aware repeat serves as
/// `EXDATE`s: from the start of last year to the end of next year, in the
/// home's zone.
pub(crate) fn skipped_stretch(tz: &TimeZone, now: i64) -> (i64, i64) {
    let (y, _, _) = homesm_base::time::civil_from_days(tz.local_day(now));
    (
        tz.at_day_time(homesm_base::time::days_from_civil(y - 1, 1, 1), 0),
        tz.at_day_time(homesm_base::time::days_from_civil(y + 2, 1, 1), 0),
    )
}

/// The days holiday-aware repeats leave out changed in these homes (all
/// with `None`): their areas or kinds, their school holidays, or the year
/// they are served for. Each such event moves on to a new change in
/// one transaction, so a phone that syncs by the change counter reads it
/// again, and its calendar's index is worked out again.
pub async fn skips_moved(core: &Arc<Core>, homes: Option<&[String]>) {
    let cals: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, x)| x.kept() && homes.is_none_or(|h| h.contains(&x.home)))
        .map(|(id, _)| id.clone())
        .collect();
    if cals.is_empty() {
        return;
    }
    let list = cals.clone();
    let moved = core
        .db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            let mut moved = Vec::new();
            for c in &list {
                if store::touch_skipping(&tx, std::slice::from_ref(c))? > 0 {
                    moved.push(c.clone());
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(moved)
        })
        .await
        .unwrap_or_default();
    for id in moved {
        rebuild(core, &id).await;
        let home = lock(&core.calendars).cals.get(&id).map(|x| x.home.clone());
        if let Some(h) = home {
            list_changed(core, &h, &id);
        }
    }
}

/// Moves a home's index on to its new day: what ended before the day
/// before goes, and the day that enters is read from `home.db` for the
/// calendars kept in HomeSM (a module sends its own).
async fn slide(core: &Arc<Core>, home: &str, now: i64) {
    let tz = core.home_time_zone(home);
    {
        // New Year: the skipped days served for the years around it move.
        let (_, m, d) = homesm_base::time::civil_from_days(tz.local_day(now));
        if (m, d) == (1, 1) {
            skips_moved(core, Some(std::slice::from_ref(&home.to_owned()))).await;
        }
    }
    let (from, to) = window(&tz, now);
    let (old_to, kept): (i64, Vec<(String, Vec<String>)>) = {
        let mut c = lock(&core.calendars);
        let kept = c
            .cals
            .iter()
            .filter(|(_, x)| x.home == home && x.kept())
            .map(|(id, x)| (id.clone(), x.sharing.people.clone()))
            .collect();
        let h = c.index.entry(home.to_owned()).or_default();
        let old_to = h.to.max(from);
        h.slide(from, to);
        (old_to, kept)
    };
    if old_to >= to {
        return;
    }
    let skips = Skips::of(core, home, old_to, to);
    for (id, people) in kept {
        let id2 = id.clone();
        let rows = core
            .db
            .call(move |dbs| store::of_calendar(&dbs.home, &id2, Some((old_to, to)), false))
            .await
            .unwrap_or_default();
        let (list, _) = expand_rows(&rows, &people, &tz, &skips, old_to, to);
        // Only what starts in the day that entered: the rest is there.
        let list: Vec<Occurrence> = list
            .into_iter()
            .filter(|o| o.occurrence.starts >= old_to)
            .collect();
        if let Some(h) = lock(&core.calendars).index.get_mut(home) {
            h.change(&id, list, &[]);
        }
    }
    // The day that entered: the rules plan its moments (nothing fires by it).
    let ids: Vec<String> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, x)| x.home == home)
        .map(|(id, _)| id.clone())
        .collect();
    crate::automation::calendar::calendars_changed(core, home, &ids);
}

/// What woke the calendars' task: the calendars whose events changed, each
/// with the next instant its values change at (worked out as it changed),
/// or every calendar (`all`: the home's time or zone moved).
#[derive(Debug, Default)]
pub struct Touched {
    pub all: bool,
    pub ids: HashMap<String, Option<i64>>,
}

/// What a wake leaves of the next instants: none when every calendar is to
/// be worked out again; a changed calendar's own, as its change worked it
/// out, or none, so that it is worked out again; the others as they were.
fn woken(next: &mut HashMap<String, i64>, t: Touched) {
    if t.all {
        next.clear();
    }
    for (id, n) in t.ids {
        match n {
            Some(n) => next.insert(id, n),
            None => next.remove(&id),
        };
    }
}

/// Sleeps until something of a calendar changes next, or a home's day
/// begins; woken when events change, for those calendars only: a change of
/// one event does not work out every calendar's values again.
async fn run(core: Arc<Core>) {
    let mut next: HashMap<String, i64> = HashMap::new();
    let mut days: HashMap<String, i64> = HashMap::new();
    loop {
        let now = now_ms();
        let ids: Vec<(String, String)> = lock(&core.calendars)
            .cals
            .iter()
            .map(|(id, c)| (id.clone(), c.home.clone()))
            .collect();
        // A home whose day began: its index moves on.
        let homes: HashSet<String> = ids.iter().map(|(_, h)| h.clone()).collect();
        for h in &homes {
            let day = core.home_time_zone(h).local_day(now);
            if days.get(h).is_some_and(|d| *d != day) {
                slide(&core, h, now).await;
                sweep_left(&core, now).await;
                next.clear();
            }
            days.insert(h.clone(), day);
        }
        next.retain(|k, _| ids.iter().any(|(i, _)| i == k));
        for (id, _) in &ids {
            let due = next.get(id).is_none_or(|n| *n <= now);
            if due && let Some(n) = publish(&core, id, now) {
                next.insert(id.clone(), n);
            }
        }
        let soonest = next.values().copied().min();
        let sleep = soonest.map(|n| (n - now_ms()).clamp(50, DAY)).unwrap_or(DAY) as u64;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(sleep)) => {}
            _ = core.calendars_wake.notified() => {
                woken(&mut next, std::mem::take(&mut *lock(&core.calendars_touched)));
            }
            _ = core.stop.notified() => return,
        }
    }
}

// ------------------------------------------------------------------ a person leaving

/// Days a personal calendar of a person who left is kept hidden before it
/// is deleted, unless an administrator keeps it as a home calendar.
pub const LEFT_DAYS: i64 = 30;

/// A person left a home (or the installation): their personal calendars
/// kept in HomeSM are hidden at once, their synced calendars removed (the
/// module revokes their sign-ins where the provider allows, and deletes
/// them with their events), their feeds and app passwords go with them
/// (the feeds' and passwords' own tables, when they are there).
pub async fn person_left(core: &Arc<Core>, home: Option<&str>, person: &str) {
    let now = now_ms();
    // Their feeds, and the feeds of their calendars, stop; leaving the
    // installation takes their app passwords too.
    feeds::left(core, person).await;
    if home.is_none() {
        passwords::revoke_all(core, person).await;
    }
    let theirs: Vec<(String, bool, String)> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, c)| home.is_none_or(|h| c.home == h) && c.sharing.owned_by(Some(person)))
        .map(|(id, c)| (id.clone(), c.kept(), c.home.clone()))
        .collect();
    for (id, kept, home) in theirs {
        if kept {
            let id2 = id.clone();
            let ok = core
                .db
                .call(move |dbs| {
                    dbs.home
                        .execute(
                            "UPDATE calendar SET hidden_since = ?2 WHERE device = ?1 AND hidden_since IS NULL",
                            params![id2, now],
                        )
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
                .await;
            if ok.is_ok() {
                let sharing = {
                    let mut c = lock(&core.calendars);
                    c.cals.get_mut(&id).map(|x| {
                        x.hidden_since = Some(now);
                        let mut s = (*x.sharing).clone();
                        s.hidden = true;
                        x.sharing = Arc::new(s);
                        x.sharing.clone()
                    })
                };
                if let Some(s) = sharing {
                    share(core, &id, &s);
                }
                list_changed(core, &home, &id);
                core.device_changed(&id);
                crate::automation::calendar::calendars_changed(core, &home, std::slice::from_ref(&id));
            }
        } else if let Some((module, mid)) = module_device(core, &id) {
            // The module's device.remove revokes and deletes; the core
            // forgets the device as it does for any removal.
            let _ = core
                .host
                .call(
                    &module,
                    proto::method::DEVICE_REMOVE,
                    json!({ "device": mid }),
                    5_000,
                )
                .await;
            core.forget_device(&id);
        }
    }
    // The rules they saved read no calendar any more and their calendar
    // steps stop (`calendar_steps_stopped`): the rules of the homes plan
    // every calendar's moments again.
    let by_home: Vec<(String, Vec<String>)> = {
        let homes: Vec<String> = match home {
            Some(h) => vec![h.to_owned()],
            None => lock(&core.model)
                .places
                .values()
                .filter(|p| p.kind == "home")
                .map(|p| p.id.clone())
                .collect(),
        };
        let c = lock(&core.calendars);
        homes
            .into_iter()
            .map(|h| {
                let ids = c
                    .cals
                    .iter()
                    .filter(|(_, x)| x.home == h)
                    .map(|(id, _)| id.clone())
                    .collect();
                (h, ids)
            })
            .collect()
    };
    for (h, ids) in by_home {
        crate::automation::calendar::calendars_changed(core, &h, &ids);
    }
}

/// Deletes the calendars hidden [`LEFT_DAYS`] ago that no administrator
/// kept or removed: personal calendars whose owner left, and calendars of
/// `calsync` this home does not know ([`orphan_row`]), which the module
/// removes first with their account where it was their last calendar.
pub async fn sweep_left(core: &Arc<Core>, now: i64) {
    let due: Vec<(String, bool)> = lock(&core.calendars)
        .cals
        .iter()
        .filter(|(_, c)| c.hidden_since.is_some_and(|t| now - t >= LEFT_DAYS * DAY))
        .map(|(id, c)| (id.clone(), c.kept()))
        .collect();
    for (id, kept) in due {
        if !kept && let Some((module, mid)) = module_device(core, &id) {
            if !core.host.is_running(&module) {
                // Removed with its module's account once it runs.
                continue;
            }
            let _ = core
                .host
                .call(
                    &module,
                    proto::method::DEVICE_REMOVE,
                    json!({ "device": mid }),
                    5_000,
                )
                .await;
        }
        let id2 = id.clone();
        let _ = core
            .db
            .call(move |dbs| {
                dbs.home
                    .execute("DELETE FROM device WHERE id = ?1", params![id2])
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await;
        core.forget_device(&id);
    }
}

#[cfg(test)]
mod canary;
#[cfg(test)]
mod dav_tests;
#[cfg(test)]
mod forecast_tests;
#[cfg(test)]
mod kids_tests;
#[cfg(test)]
mod tests;
