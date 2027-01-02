//! A person's wake-up alarm (api.md, "A wake-up alarm"): a helper of the
//! kind `alarm`, with the capability of the same name, that follows its
//! person's calendar.
//!
//! - **Its next ring** is worked out day by day from today, in the home's
//!   time zone, at most [`DAYS_AHEAD`] days ahead: a day of a type it skips
//!   (by the person's own day type, the most specific that holds) or with no
//!   time for its weekday has none; else the weekday's time, earlier for the
//!   person's first event of the day that counts (by a clash's test, read
//!   through the level function as that person), never before `earliest`.
//!   A ring already past moves on; `skip_next` drops the next one and then
//!   clears itself.
//! - **It is worked out again** when its settings, the day types or the
//!   home's calendars change, at local midnight, when the clock moves to or
//!   from summer time, and when a ring ends. The helpers' one task wakes for
//!   it exactly when it is due; nothing polls.
//! - **Ringing:** `state` becomes `ringing`, and with `notify` its person
//!   gets a notification of high importance with Snooze and Stop, which
//!   quiet hours never quieten and every device of theirs shows. Snooze
//!   rings again after `snooze` minutes with a new notification in place of
//!   the old one; Stop, or `ring_for` minutes unanswered, ends it, and the
//!   notification is marked done wherever it shows.
//! - **What it keeps** of a ring (`Run`) is written to `home.db`
//!   (`helper.state`) at each change, so that a ring, a snooze and a
//!   skipped ring hold through a restart; a ring whose time passes while
//!   the core is stopped does not ring later.
//!
//! No value and no notification carries an event's title, anything else of
//! a person's calendar, or anyone's day type but the alarm's person's.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use homesm_base::time::{DAY, MINUTE, format_rfc3339, now_ms, parse_time_of_day, weekday};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol as proto;
use homesm_rules::calendar::day_type_of;
use homesm_rules::{DayType, NotifyAction, Reader};
use rusqlite::params;
use serde::{Deserialize, Deserializer, Serialize};

use super::{Settings, current, emit, invalid};
use crate::api::ApiError;
use crate::automation::calendar as cal;
use crate::calendar::{self, Item, ItemKind, Surface};
use crate::core::{Core, lock};
use crate::model::{DeviceRec, Model};

/// The helper's kind and its capability.
pub const KIND: &str = "alarm";
pub const CAP: &str = "alarm";
/// Days a next ring is looked for, today included.
pub const DAYS_AHEAD: i64 = 8;
/// Alarms one person has at most.
pub const PER_PERSON: usize = 4;
/// The defaults: minutes before the first event, the earliest ring then,
/// minutes of `ahead`, of a snooze and of ringing unanswered.
pub const LEAD: u32 = 45;
pub const EARLIEST: &str = "05:30";
pub const AHEAD: u32 = 30;
pub const SNOOZE: u32 = 9;
pub const RING_FOR: u32 = 30;
/// The largest of each.
pub const MAX_LEAD: u32 = 240;
pub const MAX_AHEAD: u32 = 240;
pub const MAX_SNOOZE: u32 = 60;
pub const MAX_RING_FOR: u32 = 120;
/// The day types an alarm may skip, and those it skips when none are given.
pub const SKIPPABLE: [DayType; 5] = [
    DayType::Vacation,
    DayType::DayOff,
    DayType::PublicHoliday,
    DayType::HalfDay,
    DayType::SchoolHoliday,
];
pub const SKIP: [DayType; 3] = [DayType::Vacation, DayType::DayOff, DayType::PublicHoliday];
/// The answers of its notification.
pub const SNOOZE_ACTION: &str = "snooze";
pub const STOP_ACTION: &str = "stop";
/// What a notification that ended unanswered is marked.
const UNANSWERED: &str = crate::notifications::NO_ANSWER;

/// One at a time: a ring, a command and an answer each read, change and
/// keep an alarm's run whole. Taken before any other lock, never inside one.
static TURN: Mutex<()> = Mutex::new(());

// ------------------------------------------------------------------ settings

/// The time an alarm rings on each weekday, `HH:MM`; none: not that day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Times {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sun: Option<String>,
}

impl Times {
    /// Each day with its time, Monday first.
    fn all(&self) -> [(&'static str, Option<&str>); 7] {
        [
            ("mon", self.mon.as_deref()),
            ("tue", self.tue.as_deref()),
            ("wed", self.wed.as_deref()),
            ("thu", self.thu.as_deref()),
            ("fri", self.fri.as_deref()),
            ("sat", self.sat.as_deref()),
            ("sun", self.sun.as_deref()),
        ]
    }

    /// The time on a weekday (0 Sunday to 6 Saturday).
    pub fn on(&self, weekday: u32) -> Option<&str> {
        match weekday {
            0 => self.sun.as_deref(),
            1 => self.mon.as_deref(),
            2 => self.tue.as_deref(),
            3 => self.wed.as_deref(),
            4 => self.thu.as_deref(),
            5 => self.fri.as_deref(),
            _ => self.sat.as_deref(),
        }
    }
}

/// Earlier for an early event: `lead` minutes before the first event of
/// the day, never before `earliest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Early {
    pub lead: u32,
    pub earliest: String,
}

impl Default for Early {
    fn default() -> Self {
        Early {
            lead: LEAD,
            earliest: EARLIEST.to_owned(),
        }
    }
}

/// A field that null sets to nothing and leaving it out leaves alone:
/// `Some(None)` for null.
pub(crate) fn some_or_null<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Every setting left out takes its default, so that what is kept, and
/// what the API gives, says each.
pub fn normalise(s: &mut Settings) {
    s.times.get_or_insert_with(Times::default);
    s.skip.get_or_insert_with(|| SKIP.to_vec());
    s.early.get_or_insert_with(|| Some(Early::default()));
    s.ahead.get_or_insert(AHEAD);
    s.snooze.get_or_insert(SNOOZE);
    s.ring_for.get_or_insert(RING_FOR);
    s.notify.get_or_insert(true);
}

fn hhmm(x: &str) -> bool {
    x.len() == 5 && x.as_bytes()[2] == b':' && parse_time_of_day(x).is_some_and(|s| s < 86_400)
}

/// Checks an alarm's settings within its home: its person is one of the
/// home's, who has fewer than [`PER_PERSON`] other alarms.
pub(super) fn check(
    core: &Core,
    home: &str,
    s: &Settings,
    own_id: Option<&str>,
) -> Result<Vec<proto::PartCapability>, ApiError> {
    let person = s
        .person
        .as_deref()
        .ok_or_else(|| invalid("/person", "the person the alarm is for"))?;
    if !crate::calendars::edit::of_home(&lock(&core.model), home, person) {
        return Err(invalid("/person", "a person of this home"));
    }
    let others = lock(&core.helpers)
        .settings
        .iter()
        .filter(|(id, x)| {
            x.kind == KIND && x.person.as_deref() == Some(person) && Some(id.as_str()) != own_id
        })
        .count();
    if others >= PER_PERSON {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "at most 4 alarms a person",
        ));
    }
    if let Some(t) = &s.times {
        for (day, x) in t.all() {
            if x.is_some_and(|x| !hhmm(x)) {
                return Err(invalid(&format!("/times/{day}"), "a time such as 06:45"));
            }
        }
    }
    if let Some(k) = &s.skip {
        if k.iter().any(|d| !SKIPPABLE.contains(d)) {
            return Err(invalid(
                "/skip",
                "vacation, day_off, public_holiday, half_day or school_holiday",
            ));
        }
        if k.iter().enumerate().any(|(i, d)| k[..i].contains(d)) {
            return Err(invalid("/skip", "each day type once"));
        }
    }
    if let Some(Some(e)) = &s.early {
        if e.lead > MAX_LEAD {
            return Err(invalid("/early/lead", "0 to 240 minutes"));
        }
        if !hhmm(&e.earliest) {
            return Err(invalid("/early/earliest", "a time such as 05:30"));
        }
    }
    if s.ahead.is_some_and(|x| x > MAX_AHEAD) {
        return Err(invalid("/ahead", "0 to 240 minutes"));
    }
    if s.snooze.is_some_and(|x| !(1..=MAX_SNOOZE).contains(&x)) {
        return Err(invalid("/snooze", "1 to 60 minutes"));
    }
    if s.ring_for.is_some_and(|x| !(1..=MAX_RING_FOR).contains(&x)) {
        return Err(invalid("/ring_for", "1 to 120 minutes"));
    }
    Ok(vec![proto::PartCapability::new(CAP)])
}

/// The person of an alarm's device, for its rights (`Model::right_of`).
pub fn person_of(d: &DeviceRec) -> Option<&str> {
    let h = d.helper.as_ref()?;
    (d.module == super::MODULE && h["type"] == KIND)
        .then(|| h["person"].as_str())
        .flatten()
}

fn skips(s: &Settings) -> &[DayType] {
    s.skip.as_deref().unwrap_or(&SKIP)
}

fn minutes(x: Option<u32>, default: u32) -> i64 {
    i64::from(x.unwrap_or(default)) * MINUTE
}

// ------------------------------------------------------------------ the next ring

/// Why a ring is when it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Time,
    EarlyEvent,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Time => "time",
            Why::EarlyEvent => "early_event",
        }
    }
}

/// A ring: when, and why then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    pub at: i64,
    pub why: Why,
}

/// A day the alarm looks at: the local day, the person's own type of it,
/// and when their first event of the day that counts starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    pub day: i64,
    pub kind: DayType,
    pub first: Option<i64>,
}

/// A day's ring, if it rings that day.
pub fn ring_on(s: &Settings, tz: &TimeZone, d: &Day) -> Option<Ring> {
    if skips(s).contains(&d.kind) {
        return None;
    }
    let secs = parse_time_of_day(s.times.as_ref()?.on(weekday(d.day))?)?;
    let base = tz.at_day_time(d.day, secs);
    if let (Some(Some(e)), Some(first)) = (&s.early, d.first) {
        let wanted = first - i64::from(e.lead) * MINUTE;
        let floor = parse_time_of_day(&e.earliest).map_or(i64::MIN, |x| tz.at_day_time(d.day, x));
        let at = wanted.max(floor);
        if at < base {
            return Some(Ring {
                at,
                why: Why::EarlyEvent,
            });
        }
    }
    Some(Ring {
        at: base,
        why: Why::Time,
    })
}

/// The next ring after `now` and, with `skip_next`, the ring it drops.
pub fn plan(
    s: &Settings,
    tz: &TimeZone,
    days: &[Day],
    now: i64,
    skip_next: bool,
) -> (Option<Ring>, Option<i64>) {
    let mut rings = days
        .iter()
        .filter_map(|d| ring_on(s, tz, d))
        .filter(|r| r.at > now);
    let first = rings.next();
    if !skip_next {
        return (first, None);
    }
    (rings.next(), first.map(|r| r.at))
}

/// Whether an occurrence counts for a person's alarm, by a clash's test: an
/// event, busy, not cancelled, not declined, timed and shorter than a day,
/// that holds the person's time (they are among its people, or it names
/// nobody and its calendar is theirs).
pub(crate) fn counts(i: &Item, person: &str) -> bool {
    i.kind == ItemKind::Event
        && i.busy
        && i.status.as_deref() != Some("cancelled")
        && !i.declined
        && !i.all_day
        && i.ends - i.starts < DAY
        && cal::rule_item(i).is_for(person)
}

/// What the days need of the model, copied while it is held.
struct Facts {
    tz: TimeZone,
    today: i64,
    days: Option<cal::DayFacts>,
    firsts: BTreeMap<i64, i64>,
}

impl Facts {
    /// The person's day types and, when it rings earlier for one, their
    /// first events that count, each as that person reads them: a person
    /// who left the home has none.
    fn of(core: &Core, m: &Model, home: &str, s: &Settings, now: i64) -> Facts {
        let tz = m.tz_of(home).clone();
        let today = tz.local_day(now);
        let mut out = Facts {
            today,
            days: None,
            firsts: BTreeMap::new(),
            tz: tz.clone(),
        };
        let Some(person) = s.person.as_deref() else {
            return out;
        };
        let reader = Reader::person(person);
        if cal::gone(m, home, &reader) {
            return out;
        }
        let (from, to) = (tz.at_day_time(today, 0), tz.at_day_time(today + DAYS_AHEAD, 0));
        out.days = Some(cal::DayFacts::of(core, m, home, &reader, Some(person), from, to));
        if matches!(s.early, Some(Some(_))) {
            let v = cal::viewer(m, home, Some(person));
            for i in cal::whole_items(core, home, &[], from, to) {
                // A calendar of days off or vacation makes day types, never a ring.
                if cal::settings_of(core, m, &i.calendar).mark.is_some() {
                    continue;
                }
                let Some(seen) = calendar::seen(&v, Surface::Rule, &i) else {
                    continue;
                };
                if seen.starts < from || !counts(&seen, person) {
                    continue;
                }
                let e = out.firsts.entry(tz.local_day(seen.starts)).or_insert(seen.starts);
                *e = (*e).min(seen.starts);
            }
        }
        out
    }

    /// The days, from today; none for a person who is not of the home.
    fn days(&self, core: &Core) -> Vec<Day> {
        let Some(facts) = &self.days else {
            return Vec::new();
        };
        (self.today..self.today + DAYS_AHEAD)
            .map(|day| Day {
                day,
                kind: day_type_of(&facts.types(core, day)),
                first: self.firsts.get(&day).copied(),
            })
            .collect()
    }
}

/// The next instant after `from`, up to `to`, at which the zone's offset
/// from UTC changes (summer time begins or ends), to the millisecond.
fn offset_change(tz: &TimeZone, from: i64, to: i64) -> Option<i64> {
    let o = tz.offset_at(from);
    if tz.offset_at(to) == o {
        return None;
    }
    let (mut lo, mut hi) = (from, to);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if tz.offset_at(mid) == o {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(hi)
}

// ------------------------------------------------------------------ the run

/// Whether it rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Off,
    Ringing,
    Snoozed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Ringing => "ringing",
            State::Snoozed => "snoozed",
        }
    }
}

/// An alarm as it runs. All but the next ring is kept in `home.db`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub state: State,
    /// When it began to ring, while it rings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<i64>,
    /// The notification of the ring, while it rings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_next: bool,
    /// The ring `skip_next` drops: once it has passed, `skip_next` clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<i64>,
    /// The next ring, worked out again at start.
    #[serde(skip)]
    pub next: Option<Ring>,
}

impl Run {
    fn kept(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

homesm_words::words! {
    /// The words of its notification.
    struct Words: "alarm." {
        /// `{time}`
        message,
        snooze,
        stop,
    }
}

/// Its person's notification of a ring, of high importance (quiet hours
/// never quieten it), on every device of theirs and the channels they
/// chose: the time and the two buttons, nothing of a calendar.
fn notify(core: &Arc<Core>, id: &str, s: &Settings, now: i64) -> Option<String> {
    let person = s.person.as_deref()?;
    let (home, lang, time) = {
        let m = lock(&core.model);
        let home = m.device_home(id).unwrap_or(crate::model::FIRST_HOME).to_owned();
        let lang = m.locale_of(person);
        let c = m.tz_of(&home).civil(now);
        let time = homesm_words::clock(&lang, c.hour, c.minute);
        (home, lang, time)
    };
    let Words {
        message,
        snooze,
        stop,
    } = Words::of(&lang);
    let actions = [
        NotifyAction {
            id: SNOOZE_ACTION.into(),
            label: snooze.into(),
            link: None,
        },
        NotifyAction {
            id: STOP_ACTION.into(),
            label: stop.into(),
            link: None,
        },
    ];
    let cause = Cause {
        by: CauseBy::Device,
        id: Some(id.to_owned()),
        parent: None,
    };
    Some(crate::automation::notify_one(
        core,
        &home,
        person,
        None,
        &message.replace("{time}", &time),
        "high",
        &actions,
        &cause,
        now,
    ))
}

/// Marks a ring's notification done, wherever it shows: answered with
/// `action` unless its person answered it already.
fn close(core: &Core, note: Option<String>, action: &str) {
    if let Some(id) = note {
        crate::notifications::close(core, |n| n.id == id, action);
    }
}

fn ring(core: &Arc<Core>, id: &str, s: &Settings, run: &mut Run, now: i64) {
    // A new ring in place of one that still rings.
    close(core, run.note.take(), UNANSWERED);
    run.state = State::Ringing;
    run.since = Some(now);
    run.snoozed_until = None;
    if s.notify != Some(false) {
        run.note = notify(core, id, s, now);
    }
}

fn end(core: &Core, run: &mut Run, action: &str) {
    close(core, run.note.take(), action);
    run.state = State::Off;
    run.since = None;
    run.snoozed_until = None;
}

fn snooze(core: &Core, s: &Settings, run: &mut Run, now: i64, action: &str) {
    close(core, run.note.take(), action);
    run.state = State::Snoozed;
    run.since = None;
    run.snoozed_until = Some(now + minutes(s.snooze, SNOOZE));
}

/// What is due at `now`: a snooze over rings again, a ring unanswered for
/// `ring_for` ends, the next ring rings, a dropped ring that has passed
/// clears `skip_next`. A ring or a snooze's end `ring_for` ago or more (the
/// machine slept, the clock was set forward) does not ring: it would have
/// stopped by itself by now.
fn tick(core: &Arc<Core>, id: &str, s: &Settings, run: &mut Run, now: i64) {
    let ring_for = minutes(s.ring_for, RING_FOR);
    match run.state {
        State::Snoozed if run.snoozed_until.is_none_or(|t| t <= now) => {
            if run.snoozed_until.is_none_or(|t| t + ring_for <= now) {
                end(core, run, UNANSWERED);
            } else {
                ring(core, id, s, run, now);
            }
        }
        State::Ringing if run.since.is_none_or(|t| t + ring_for <= now) => end(core, run, UNANSWERED),
        _ => {}
    }
    if let Some(r) = run.next.filter(|r| r.at <= now) {
        run.next = None;
        if now - r.at < ring_for {
            ring(core, id, s, run, now);
        }
    }
    if run.skip_next && run.skipped.is_some_and(|t| t <= now) {
        run.skip_next = false;
        run.skipped = None;
    }
}

/// Works out the next ring from now.
fn work_out(core: &Core, id: &str, s: &Settings, run: &mut Run, now: i64) {
    let facts = {
        let m = lock(&core.model);
        let home = m.device_home(id).unwrap_or(crate::model::FIRST_HOME).to_owned();
        Facts::of(core, &m, &home, s, now)
    };
    let days = facts.days(core);
    let (next, skipped) = plan(s, &facts.tz, &days, now, run.skip_next);
    run.next = next;
    // Nothing to drop yet: the next one found later is dropped.
    run.skipped = if run.skip_next { skipped } else { None };
}

/// When the alarm needs looking at next: its next ring, the end of a ring
/// or a snooze, the ring it drops, local midnight, the next change of the
/// clock to or from summer time.
fn due(s: &Settings, run: &Run, tz: &TimeZone, now: i64) -> Option<i64> {
    let mut at = vec![tz.at_day_time(tz.local_day(now) + 1, 0)];
    at.extend(run.next.map(|r| r.at));
    if run.skip_next {
        at.extend(run.skipped);
    }
    match run.state {
        State::Ringing => at.extend(run.since.map(|t| t + minutes(s.ring_for, RING_FOR))),
        State::Snoozed => at.extend(run.snoozed_until),
        State::Off => {}
    }
    at.extend(offset_change(tz, now, now + DAYS_AHEAD * DAY));
    at.into_iter().filter(|t| *t > now).min()
}

/// The capability's values of a run.
fn values(s: &Settings, run: &Run) -> [(&'static str, Data); 6] {
    let at = |t: Option<i64>| t.map_or(Data::Null, |t| Data::Text(format_rfc3339(t)));
    let ahead = minutes(s.ahead, AHEAD);
    [
        ("state", Data::Text(run.state.as_str().into())),
        ("next", at(run.next.map(|r| r.at))),
        ("ahead", at(run.next.map(|r| r.at - ahead))),
        (
            "why",
            run.next.map_or(Data::Null, |r| Data::Text(r.why.as_str().into())),
        ),
        ("snoozed_until", at(run.snoozed_until)),
        ("skip_next", Data::Bool(run.skip_next)),
    ]
}

/// Keeps a run, sets when it is due, writes what changed of it to
/// `home.db` and gives its values that changed.
fn finish(core: &Arc<Core>, id: &str, s: &Settings, before: &Run, run: Run, now: i64, cause: Option<Cause>) {
    let tz = core.device_time_zone(id);
    let at = due(s, &run, &tz, now);
    {
        let mut h = lock(&core.helpers);
        // Removed meanwhile: nothing is kept.
        if !h.settings.contains_key(id) {
            return;
        }
        h.alarms.insert(id.to_owned(), run.clone());
        match at {
            Some(t) => h.due.insert(id.to_owned(), t),
            None => h.due.remove(id),
        };
    }
    if before.kept() != run.kept() {
        let (id2, st) = (id.to_owned(), run.kept());
        core.db.post(move |dbs| {
            let _ = dbs
                .home
                .execute("UPDATE helper SET state = ?1 WHERE device = ?2", params![st, id2]);
        });
    }
    let key = |v: &str| (id.to_owned(), "main".to_owned(), CAP.to_owned(), v.to_owned());
    let changed: Vec<(&str, &str, Data)> = values(s, &run)
        .into_iter()
        .filter(|(v, d)| current(core, &key(v)).map(|x| x.0) != Some(d.clone()))
        .map(|(v, d)| (CAP, v, d))
        .collect();
    emit(core, id, changed, cause);
    core.helpers_wake.notify_one();
}

fn settings_of(core: &Core, id: &str) -> Option<(Settings, Run)> {
    let h = lock(&core.helpers);
    let s = h.settings.get(id).filter(|s| s.kind == KIND)?.clone();
    Some((s, h.alarms.get(id).cloned().unwrap_or_default()))
}

/// Works an alarm out again at `now`, after what was due then.
pub(crate) fn refresh_at(core: &Arc<Core>, id: &str, now: i64) {
    let _turn = lock(&TURN);
    let Some((s, mut run)) = settings_of(core, id) else {
        return;
    };
    let before = run.clone();
    tick(core, id, &s, &mut run, now);
    work_out(core, id, &s, &mut run, now);
    finish(core, id, &s, &before, run, now, None);
}

/// Works an alarm out again now (the helpers' `refresh`).
pub(super) fn refresh(core: &Arc<Core>, id: &str) {
    refresh_at(core, id, now_ms());
}

/// The alarms of homes are worked out again: their day types or
/// calendars, or their clock, changed.
pub fn homes_changed(core: &Arc<Core>, homes: &[String]) {
    let ids: Vec<String> = {
        let h = lock(&core.helpers);
        let m = lock(&core.model);
        h.settings
            .iter()
            .filter(|(id, s)| {
                s.kind == KIND && m.device_home(id).is_some_and(|x| homes.iter().any(|y| y == x))
            })
            .map(|(id, _)| id.clone())
            .collect()
    };
    for id in ids {
        refresh(core, &id);
    }
}

/// An alarm's command, at `now`: what the operation's evidence says.
pub(crate) fn command_at(
    core: &Arc<Core>,
    id: &str,
    command: &str,
    args: &BTreeMap<String, Data>,
    cause: &Cause,
    now: i64,
) -> Result<&'static str, ApiError> {
    let skip = match command {
        "skip" => Some(
            args.get("skip_next")
                .and_then(Data::as_bool)
                .ok_or_else(|| invalid("/args/skip_next", "true or false"))?,
        ),
        "snooze" | "stop" | "ring" => None,
        _ => {
            return Err(ApiError::unsupported(format!(
                "this helper has no command alarm.{command}"
            )));
        }
    };
    let _turn = lock(&TURN);
    let (s, mut run) = settings_of(core, id).ok_or_else(|| ApiError::not_found("helper"))?;
    let before = run.clone();
    tick(core, id, &s, &mut run, now);
    let out = match command {
        "snooze" if run.state == State::Off => Err(ApiError::conflict("the alarm is not ringing")),
        "snooze" => {
            snooze(core, &s, &mut run, now, SNOOZE_ACTION);
            Ok("the alarm was snoozed")
        }
        "stop" => {
            end(core, &mut run, STOP_ACTION);
            Ok("the alarm was stopped")
        }
        "ring" => {
            ring(core, id, &s, &mut run, now);
            Ok("the alarm rang")
        }
        _ => {
            run.skip_next = skip == Some(true);
            Ok(if run.skip_next {
                "the next ring is skipped"
            } else {
                "the next ring rings"
            })
        }
    };
    work_out(core, id, &s, &mut run, now);
    finish(core, id, &s, &before, run, now, Some(cause.clone()));
    out
}

/// An alarm's command (the helpers' `command`).
pub(super) fn command(
    core: &Arc<Core>,
    id: &str,
    command: &str,
    args: &BTreeMap<String, Data>,
    cause: &Cause,
) -> Result<&'static str, ApiError> {
    command_at(core, id, command, args, cause, now_ms())
}

/// A notification was answered: when it is a ring's, Snooze snoozes the
/// alarm and Stop (or dismissing it) stops it, as its person, who alone
/// gets it. Whether it was one.
pub(crate) fn answered_at(core: &Arc<Core>, notification: &str, action: &str, now: i64) -> bool {
    let _turn = lock(&TURN);
    let id = lock(&core.helpers)
        .alarms
        .iter()
        .find(|(_, r)| r.note.as_deref() == Some(notification))
        .map(|(id, _)| id.clone());
    let Some(id) = id else { return false };
    let Some((s, mut run)) = settings_of(core, &id) else {
        return true;
    };
    let before = run.clone();
    if action == SNOOZE_ACTION {
        snooze(core, &s, &mut run, now, action);
    } else {
        end(core, &mut run, action);
    }
    let cause = s.person.clone().map(|p| Cause {
        by: CauseBy::Person,
        id: Some(p),
        parent: None,
    });
    work_out(core, &id, &s, &mut run, now);
    finish(core, &id, &s, &before, run, now, cause);
    true
}

/// [`answered_at`] now (`automation::answer_by`).
pub fn answered(core: &Arc<Core>, notification: &str, action: &str) -> bool {
    answered_at(core, notification, action, now_ms())
}

/// An alarm was removed: a ring's notification is marked done.
pub(super) fn forgotten(core: &Core, run: Run) {
    let _turn = lock(&TURN);
    close(core, run.note, UNANSWERED);
}

#[cfg(test)]
mod tests;
