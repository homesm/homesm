//! The home's Holiday suggested or set from a calendar (api.md, "The
//! holiday from a calendar"): an event of at least one night for every
//! resident, or days that each resident's own calendar marked `vacation`
//! covers, offer the people who may configure the home to put it on
//! Holiday, once more the day before it starts when nobody answered; with
//! `holiday_from_calendars` `automatic`, such an event on a trusted
//! calendar sets it by itself, with a notice that undoes it. The holiday
//! follows its event: it is offered to move or end with it, or moves and
//! ends by itself when the calendar set it.
//!
//! Each question is kept in `home.db` (`holiday_question`, one row per
//! home and event), so that an answer after a restart still counts and the
//! day-before question still comes. Its words are in each reader's
//! language ([`super::words`]), its title at each reader's level.

use std::sync::Arc;

use homesm_base::time::{HOUR, now_ms};
use rusqlite::params;

use super::words::{self, Say};
use crate::automation::calendar as cal;
use crate::calendar::{Detail, Item, Surface};
use crate::core::{Core, lock};
use crate::model::Model;
use crate::presence::{FromCalendars, Holiday, HolidayEvent};

/// The longest holiday a calendar's event sets: 90 days, as by hand.
pub const MAX_HOLIDAY_DAYS: i64 = 90;
/// How far ahead an event starts for its holiday to be suggested: 90 days.
pub const SUGGEST_AHEAD_DAYS: i64 = 90;
/// Questions about the holiday kept at most, in all homes: the oldest go.
pub const MAX_QUESTIONS: usize = 64;
/// Notifications one question keeps, at most: its askers, asked twice.
pub const MAX_QUESTION_NOTES: usize = 40;
/// The question once more comes at 09:00 of the home's day before the
/// event starts (as a list's date falls due at 09:00)...
pub const AGAIN_AT: u32 = 9 * 3600;
/// ...when that is at least 12 hours after it was first asked.
pub const AGAIN_AFTER_MS: i64 = 12 * HOUR;
/// Occurrences read of a resident's vacation calendars for one question.
const MAX_VACATION_READ: usize = 500;

/// What a question asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Put the home on holiday for the event's days.
    On,
    /// The event moved: move the holiday too.
    Move,
    /// The event was removed or cancelled: end the holiday.
    End,
    /// The calendar set it by itself: undo it.
    Undo,
}

impl Ask {
    fn as_str(self) -> &'static str {
        match self {
            Ask::On => "on",
            Ask::Move => "move",
            Ask::End => "end",
            Ask::Undo => "undo",
        }
    }
    fn parse(s: &str) -> Option<Ask> {
        Some(match s {
            "on" => Ask::On,
            "move" => Ask::Move,
            "end" => Ask::End,
            "undo" => Ask::Undo,
            _ => return None,
        })
    }
    fn say(self) -> Say {
        match self {
            Ask::On => Say::On,
            Ask::Move => Say::Move,
            Ask::End => Say::End,
            Ask::Undo => Say::Undo,
        }
    }
}

/// A question about the home's holiday, about one event.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Question {
    pub home: String,
    pub calendar: String,
    pub event: String,
    pub ask: Ask,
    /// The holiday's first and last day, as local days since 1970.
    pub first: i64,
    pub last: i64,
    /// The days were cut to 90.
    pub cut: bool,
    /// The notifications that ask it.
    pub notes: Vec<String>,
    /// When it is asked once more, nobody answering.
    pub again: Option<i64>,
    /// Answered No: asked again only when the event's dates change.
    pub no: bool,
}

impl Question {
    fn key(&self) -> (&str, &str, &str) {
        (&self.home, &self.calendar, &self.event)
    }
}

/// The questions kept, the oldest first, and the timer of the next one
/// asked once more: held with the rules (`Automation::holiday`), whose lock
/// is taken alone here.
#[derive(Debug, Default)]
pub struct HolidayQuestions {
    list: Vec<Question>,
    again: Option<tokio::task::AbortHandle>,
}

/// The event a home's holiday follows, as last seen whole, held with the
/// holiday in memory for its title (`GET /presence`, at each reader's level).
fn follow_seen(core: &Core, home: &str, item: &Item) {
    let mut m = lock(&core.model);
    let hp = m.presence.at(home);
    if let Some(e) = hp.household.holiday.as_mut().and_then(|h| h.event.as_mut())
        && e.calendar == item.calendar
        && e.event == item.event
    {
        e.seen = Some(Arc::new(item.clone()));
    }
}

fn date(d: i64) -> String {
    let (y, m, da) = homesm_base::time::civil_from_days(d);
    format!("{y:04}-{m:02}-{da:02}")
}

/// The days an event covers for a holiday: its first and last date in the
/// home's time zone, at most 90 days, and whether they were cut; none when
/// it lasts no night.
pub(crate) fn holiday_days(item: &Item, tz: &homesm_base::tz::TimeZone) -> Option<(i64, i64, bool)> {
    let first = tz.local_day(item.starts);
    let last = tz.local_day((item.ends - 1).max(item.starts));
    span(first, last)
}

/// A run of days as a holiday takes it: two dates at least, cut to 90.
fn span(first: i64, last: i64) -> Option<(i64, i64, bool)> {
    (last > first).then(|| {
        let cut = last > first + MAX_HOLIDAY_DAYS - 1;
        (first, last.min(first + MAX_HOLIDAY_DAYS - 1), cut)
    })
}

/// Whether an event counts for the home's holiday by its people: it lasts
/// at least one night, is not cancelled, and is for every resident.
pub(crate) fn counts_for_holiday(item: &Item, residents: &[String], tz: &homesm_base::tz::TimeZone) -> bool {
    !residents.is_empty()
        && item.status.as_deref() != Some("cancelled")
        && holiday_days(item, tz).is_some()
        && residents.iter().all(|r| item.people.contains(r))
}

/// The home's residents (A39).
fn residents(m: &Model, home: &str) -> Vec<String> {
    m.people
        .keys()
        .filter(|p| crate::presence::info(m, home, p).is_some_and(|i| i.role == homesm_rules::Role::Resident))
        .cloned()
        .collect()
}

/// The people who may configure the home and see the event, each with
/// their language and the title they see: its title from `titles` on, else
/// "An event covering everyone" in their words.
fn askers(m: &Model, home: &str, item: &Item) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for (id, p) in &m.people {
        if p.rights.home < crate::model::Right::Configure || crate::presence::info(m, home, id).is_none() {
            continue;
        }
        let v = cal::viewer(m, home, Some(id));
        let Some(seen) = crate::calendar::seen(&v, Surface::App, item) else {
            continue;
        };
        let lang = m.locale_of(id);
        let title = match (&seen.title, seen.detail) {
            (Some(t), d) if d >= Detail::Titles => t.clone(),
            _ => words::covering_everyone(&lang).to_owned(),
        };
        out.push((id.clone(), lang, title));
    }
    out
}

// ------------------------------------------------------------------ kept in home.db

/// Reads the questions kept, and plans the next one asked once more.
pub async fn start(core: &Arc<Core>) {
    let rows = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT home, calendar, event, ask, first_day, last_day, cut, notes, again, no
                     FROM holiday_question ORDER BY asked",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, bool>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, bool>(9)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            Ok(rows.flatten().collect::<Vec<_>>())
        })
        .await
        .unwrap_or_default();
    let list: Vec<Question> = rows
        .into_iter()
        .filter_map(
            |(home, calendar, event, ask, first, last, cut, notes, again, no)| {
                Some(Question {
                    home,
                    calendar,
                    event,
                    ask: Ask::parse(&ask)?,
                    first,
                    last,
                    cut,
                    notes: serde_json::from_str(&notes).unwrap_or_default(),
                    again,
                    no,
                })
            },
        )
        .collect();
    lock(&core.auto).holiday.list = list;
    plan_again(core);
}

fn save(core: &Core, q: &Question) {
    let q = q.clone();
    let notes = serde_json::to_string(&q.notes).unwrap_or_else(|_| "[]".into());
    let now = now_ms();
    core.db.post(move |dbs| {
        let _ = dbs.home.execute(
            "INSERT INTO holiday_question (home, calendar, event, ask, first_day, last_day, cut, notes, again, no, asked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (home, calendar, event) DO UPDATE SET ask = ?4, first_day = ?5, last_day = ?6,
                cut = ?7, notes = ?8, again = ?9, no = ?10",
            params![
                q.home,
                q.calendar,
                q.event,
                q.ask.as_str(),
                q.first,
                q.last,
                q.cut,
                notes,
                q.again,
                q.no,
                now
            ],
        );
    });
}

fn unsave(core: &Core, home: &str, calendar: &str, event: &str) {
    let (h, c, e) = (home.to_owned(), calendar.to_owned(), event.to_owned());
    core.db.post(move |dbs| {
        let _ = dbs.home.execute(
            "DELETE FROM holiday_question WHERE home = ?1 AND calendar = ?2 AND event = ?3",
            params![h, c, e],
        );
    });
}

/// Keeps a question in place of the one about its event; the oldest go
/// past [`MAX_QUESTIONS`].
fn put(core: &Core, q: Question) {
    let gone: Vec<Question> = {
        let mut a = lock(&core.auto);
        let qs = &mut a.holiday.list;
        qs.retain(|x| x.key() != q.key());
        qs.push(q.clone());
        let excess = qs.len().saturating_sub(MAX_QUESTIONS);
        qs.drain(..excess).collect()
    };
    for g in gone {
        unsave(core, &g.home, &g.calendar, &g.event);
    }
    save(core, &q);
}

/// The question about an event, taken away.
fn take(core: &Core, home: &str, calendar: &str, event: &str) -> Option<Question> {
    let q = {
        let mut a = lock(&core.auto);
        let qs = &mut a.holiday.list;
        let i = qs.iter().position(|x| x.key() == (home, calendar, event))?;
        qs.remove(i)
    };
    unsave(core, home, calendar, event);
    Some(q)
}

fn kept(core: &Core, home: &str, calendar: &str, event: &str) -> Option<Question> {
    lock(&core.auto)
        .holiday
        .list
        .iter()
        .find(|x| x.key() == (home, calendar, event))
        .cloned()
}

// ------------------------------------------------------------------ asking

/// Asks a question of the people who may configure the home and see the
/// event, each in their language, and keeps it with its notifications.
fn ask(core: &Arc<Core>, item: &Item, mut q: Question) {
    let now = now_ms();
    let (people, this_year) = {
        let m = lock(&core.model);
        let tz = m.tz_of(&q.home).clone();
        let (y, _, _) = homesm_base::time::civil_from_days(tz.local_day(now));
        (askers(&m, &q.home, item), y)
    };
    let cause = homesm_base::Cause::system();
    for (person, lang, title) in people {
        let days = match q.ask {
            Ask::End => String::new(),
            _ => words::days(&lang, q.first, q.last, this_year),
        };
        let text = words::message(&lang, q.ask.say(), &title, &days, q.cut);
        let acts: Vec<homesm_rules::NotifyAction> = words::actions(&lang, q.ask.say())
            .into_iter()
            .map(|(id, label)| homesm_rules::NotifyAction {
                id: id.to_owned(),
                label: label.to_owned(),
                link: None,
            })
            .collect();
        let id = crate::automation::notify_one(
            core,
            &q.home,
            &person,
            Some(words::title(&lang)),
            &text,
            "normal",
            &acts,
            &cause,
            now,
        );
        q.notes.push(id);
    }
    let excess = q.notes.len().saturating_sub(MAX_QUESTION_NOTES);
    q.notes.drain(..excess);
    put(core, q);
    plan_again(core);
}

/// When a suggestion is asked once more: 09:00 of the home's day before
/// its first day, when that is at least 12 hours from now.
fn again_at(tz: &homesm_base::tz::TimeZone, first: i64, now: i64) -> Option<i64> {
    let at = tz.at_day_time(first - 1, AGAIN_AT);
    (at - now >= AGAIN_AFTER_MS).then_some(at)
}

/// Suggests the home's holiday for days an event gives, or sets it by
/// itself (`automatic`); a suggestion already asked for those days, or
/// answered No for them, is not asked again.
fn suggest(core: &Arc<Core>, home: &str, item: &Item, (first, last, cut): (i64, i64, bool), automatic: bool) {
    let now = now_ms();
    let tz = lock(&core.model).tz_of(home).clone();
    let today = tz.local_day(now);
    if first > today + SUGGEST_AHEAD_DAYS || last < today {
        return;
    }
    if let Some(q) = kept(core, home, &item.calendar, &item.event)
        && q.ask == Ask::On
        && (q.first, q.last) == (first, last)
    {
        return;
    }
    // Days another event of the home already asks about.
    if lock(&core.auto)
        .holiday
        .list
        .iter()
        .any(|q| q.home == home && q.ask == Ask::On && (q.first, q.last) == (first, last) && !q.no)
    {
        return;
    }
    let q = Question {
        home: home.to_owned(),
        calendar: item.calendar.clone(),
        event: item.event.clone(),
        ask: if automatic { Ask::Undo } else { Ask::On },
        first,
        last,
        cut,
        notes: Vec::new(),
        again: if automatic {
            None
        } else {
            again_at(&tz, first, now)
        },
        no: false,
    };
    if !automatic {
        ask(core, item, q);
        return;
    }
    let h = Holiday {
        from: Some(date(first)),
        until: date(last),
        end_on_return: true,
        event: Some(HolidayEvent {
            calendar: item.calendar.clone(),
            event: item.event.clone(),
            automatic: true,
            seen: None,
        }),
    };
    let (core, home, item) = (core.clone(), home.to_owned(), item.clone());
    tokio::spawn(async move {
        if crate::presence::set_holiday(&core, &home, Some(h), None)
            .await
            .is_ok()
        {
            follow_seen(&core, &home, &item);
            ask(&core, &item, q);
        }
    });
}

/// A calendar's store took a change of an event: the home's holiday is
/// suggested, set, moved or ended (api.md, "The holiday from a calendar").
pub fn holiday_event(core: &Arc<Core>, home: &str, moment: homesm_rules::StoreMoment, item: &Item) {
    let (tz, res, (holiday, from_cals), mark) = {
        let m = lock(&core.model);
        let mark = cal::settings_of(core, &m, &item.calendar).mark;
        (
            m.tz_of(home).clone(),
            residents(&m, home),
            crate::presence::holiday_of(&m, home),
            mark,
        )
    };
    let removed = moment == homesm_rules::StoreMoment::Removed || item.status.as_deref() == Some("cancelled");
    let follows = holiday
        .as_ref()
        .and_then(|h| h.event.as_ref())
        .filter(|e| e.calendar == item.calendar && e.event == item.event)
        .cloned();
    if let Some(e) = follows {
        follow(core, home, item, holiday, &e, removed, &tz);
        return;
    }
    if removed {
        let _ = take(core, home, &item.calendar, &item.event);
        return;
    }
    let automatic = from_cals == FromCalendars::Automatic && item.sharing.trusted;
    if counts_for_holiday(item, &res, &tz) {
        if let Some(days) = holiday_days(item, &tz) {
            let answered_no = kept(core, home, &item.calendar, &item.event)
                .is_some_and(|q| q.no && (q.first, q.last) == (days.0, days.1));
            if !answered_no {
                suggest(core, home, item, days, automatic);
            }
        }
        return;
    }
    // Not for everyone by its people: the days each resident's own
    // calendar marked vacation covers, read from the calendars' stores.
    if mark.as_deref() == Some("vacation") && !res.is_empty() {
        let (core, home, item) = (core.clone(), home.to_owned(), item.clone());
        tokio::spawn(async move {
            let Some((days, all_trusted)) = vacation_days(&core, &home, &item, &res).await else {
                return;
            };
            let answered_no = kept(&core, &home, &item.calendar, &item.event)
                .is_some_and(|q| q.no && (q.first, q.last) == (days.0, days.1));
            if !answered_no {
                let auto = from_cals == FromCalendars::Automatic && all_trusted;
                suggest(&core, &home, &item, days, auto);
            }
        });
        return;
    }
    // It no longer counts: a suggestion about it that nobody answered goes.
    if kept(core, home, &item.calendar, &item.event).is_some_and(|q| q.ask == Ask::On && !q.no) {
        let _ = take(core, home, &item.calendar, &item.event);
    }
}

/// The holiday that follows this event: it is offered to move or end with
/// it, or moves and ends by itself when the calendar set it.
fn follow(
    core: &Arc<Core>,
    home: &str,
    item: &Item,
    holiday: Option<Holiday>,
    e: &HolidayEvent,
    removed: bool,
    tz: &homesm_base::tz::TimeZone,
) {
    follow_seen(core, home, item);
    let set = |h: Option<Holiday>| {
        let (core, home, item) = (core.clone(), home.to_owned(), item.clone());
        tokio::spawn(async move {
            if crate::presence::set_holiday(&core, &home, h, None).await.is_ok() {
                follow_seen(&core, &home, &item);
            }
        });
    };
    let q = |ask: Ask, (first, last, cut): (i64, i64, bool)| Question {
        home: home.to_owned(),
        calendar: item.calendar.clone(),
        event: item.event.clone(),
        ask,
        first,
        last,
        cut,
        notes: Vec::new(),
        again: None,
        no: false,
    };
    if removed {
        if e.automatic {
            let _ = take(core, home, &item.calendar, &item.event);
            set(None);
        } else {
            ask(core, item, q(Ask::End, (0, 0, false)));
        }
        return;
    }
    let Some(days) = holiday_days(item, tz) else {
        return;
    };
    let (from, until) = (date(days.0), date(days.1));
    let same = holiday
        .as_ref()
        .is_some_and(|h| h.from.as_deref() == Some(from.as_str()) && h.until == until);
    if same {
        return;
    }
    if e.automatic {
        if let Some(mut h) = holiday {
            h.from = Some(from);
            h.until = until;
            set(Some(h));
        }
    } else {
        ask(core, item, q(Ask::Move, days));
    }
}

/// The days of an event that each resident's own calendars marked
/// `vacation` cover (calendars they own or that are for them, every
/// occurrence not cancelled), as a holiday takes them, and whether every
/// calendar that gave them is trusted.
async fn vacation_days(
    core: &Arc<Core>,
    home: &str,
    item: &Item,
    residents: &[String],
) -> Option<((i64, i64, bool), bool)> {
    let tz = core.home_time_zone(home);
    let first = tz.local_day(item.starts);
    let last = tz.local_day((item.ends - 1).max(item.starts));
    span(first, last)?;
    let (from, to) = (tz.at_day_time(first, 0), tz.at_day_time(last + 1, 0));
    // Each resident's vacation calendars, and whether they are trusted.
    let by_person: Vec<(String, Vec<(String, bool)>)> = {
        let c = lock(&core.calendars);
        residents
            .iter()
            .map(|r| {
                let mine: Vec<(String, bool)> = c
                    .cals
                    .iter()
                    .filter(|(_, x)| {
                        x.home == home && x.mark.as_deref() == Some("vacation") && x.hidden_since.is_none()
                    })
                    .filter(|(_, x)| {
                        x.sharing.owner.person() == Some(r.as_str()) || x.sharing.people.contains(r)
                    })
                    .map(|(id, x)| (id.clone(), x.sharing.trusted))
                    .collect();
                (r.clone(), mine)
            })
            .collect()
    };
    let mut covered: Option<Vec<bool>> = None;
    let mut all_trusted = true;
    for (_, cals) in &by_person {
        if cals.is_empty() {
            return None;
        }
        let ids: Vec<String> = cals.iter().map(|(id, _)| id.clone()).collect();
        all_trusted &= cals.iter().all(|(_, t)| *t);
        let (list, _) = crate::calendars::api::occurrences(core, &ids, from, to, MAX_VACATION_READ).await;
        let mut days = vec![false; (last - first + 1) as usize];
        for o in list
            .iter()
            .filter(|o| o.occurrence.status.as_deref() != Some("cancelled"))
        {
            let a = tz.local_day(o.occurrence.starts).max(first);
            let b = tz
                .local_day((o.occurrence.ends - 1).max(o.occurrence.starts))
                .min(last);
            for d in a..=b {
                if let Some(x) = days.get_mut((d - first) as usize) {
                    *x = true;
                }
            }
        }
        covered = Some(match covered {
            None => days,
            Some(c) => c.iter().zip(days).map(|(a, b)| *a && b).collect(),
        });
    }
    // The first run of two dates or more that every resident has off.
    let c = covered?;
    let mut run: Option<(i64, i64)> = None;
    for (i, on) in c.iter().enumerate() {
        let d = first + i as i64;
        match (on, run) {
            (true, None) => run = Some((d, d)),
            (true, Some((a, _))) => run = Some((a, d)),
            (false, Some((a, b))) if b > a => break,
            (false, _) => run = None,
        }
    }
    let (a, b) = run?;
    span(a, b).map(|d| (d, all_trusted))
}

// ------------------------------------------------------------------ asked once more, the day before

/// Plans the next question asked once more: one timer for every home.
pub fn plan_again(core: &Arc<Core>) {
    let mut a = lock(&core.auto);
    let next = a.holiday.list.iter().filter_map(|q| q.again).min();
    if let Some(h) = a.holiday.again.take() {
        h.abort();
    }
    let Some(at) = next else { return };
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let core2 = core.clone();
    let task = rt.spawn(async move {
        let wait = (at - now_ms()).max(0) as u64;
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        ask_again(&core2, now_ms());
    });
    a.holiday.again = Some(task.abort_handle());
}

/// Asks once more each suggestion due by `now` that nobody answered, with
/// the event as the index holds it; one whose event is gone, or whose
/// holiday is already on from it, goes.
pub(crate) fn ask_again(core: &Arc<Core>, now: i64) {
    let due: Vec<Question> = lock(&core.auto)
        .holiday
        .list
        .iter()
        .filter(|q| q.again.is_some_and(|a| a <= now))
        .cloned()
        .collect();
    for mut q in due {
        q.again = None;
        let on = {
            let m = lock(&core.model);
            crate::presence::holiday_of(&m, &q.home)
                .0
                .and_then(|h| h.event)
                .is_some_and(|e| e.calendar == q.calendar && e.event == q.event)
        };
        let item = cal::whole_items(
            core,
            &q.home,
            std::slice::from_ref(&q.calendar),
            now - crate::calendar::BACK,
            now + crate::calendar::AHEAD,
        )
        .into_iter()
        .find(|i| i.event == q.event && i.status.as_deref() != Some("cancelled"));
        match item {
            Some(i) if q.ask == Ask::On && !q.no && !on => ask(core, &i, q),
            _ => {
                let _ = take(core, &q.home, &q.calendar, &q.event);
            }
        }
    }
    plan_again(core);
}

// ------------------------------------------------------------------ answers

/// A person answered a question about the holiday; true when it was one.
/// The holiday is set as by hand, by the person who answered.
pub fn answer(core: &Arc<Core>, notification: &str, action: &str) -> bool {
    let Some(q) = lock(&core.auto)
        .holiday
        .list
        .iter()
        .find(|q| q.notes.iter().any(|n| n == notification))
        .cloned()
    else {
        return false;
    };
    let by = lock(&core.notifications)
        .iter()
        .find(|n| n.id == notification)
        .map(|n| n.person.clone());
    let holiday = crate::presence::holiday_of(&lock(&core.model), &q.home).0;
    let next = match (q.ask, action) {
        (Ask::On, "holiday_on") => Some(Some(Holiday {
            from: Some(date(q.first)),
            until: date(q.last),
            end_on_return: true,
            event: Some(HolidayEvent {
                calendar: q.calendar.clone(),
                event: q.event.clone(),
                automatic: false,
                seen: None,
            }),
        })),
        (Ask::Move, "holiday_move") => holiday.map(|mut h| {
            h.from = Some(date(q.first));
            h.until = date(q.last);
            Some(h)
        }),
        (Ask::End, "holiday_end") | (Ask::Undo, "holiday_undo") => Some(None),
        _ => None,
    };
    match action {
        // No: kept, so that only a change of the event's dates asks again.
        "holiday_no" if q.ask == Ask::On => {
            let mut q = q.clone();
            q.no = true;
            q.again = None;
            q.notes.clear();
            put(core, q);
            plan_again(core);
        }
        // Dismissed without an answer: still asked once more the day before.
        "dismissed" => {}
        _ => {
            let _ = take(core, &q.home, &q.calendar, &q.event);
            plan_again(core);
        }
    }
    if let Some(next) = next {
        let item = cal::whole_items(
            core,
            &q.home,
            std::slice::from_ref(&q.calendar),
            now_ms() - crate::calendar::BACK,
            now_ms() + crate::calendar::AHEAD,
        )
        .into_iter()
        .find(|i| i.event == q.event);
        let core = core.clone();
        tokio::spawn(async move {
            if crate::presence::set_holiday(&core, &q.home, next, by)
                .await
                .is_ok()
                && let Some(i) = item
            {
                follow_seen(&core, &q.home, &i);
            }
        });
    }
    true
}

// ------------------------------------------------------------------ what the holiday says of its event

/// The index of a home changed: the event its holiday follows is read
/// again from it, for its title.
pub fn refresh(core: &Arc<Core>, home: &str) {
    let e = crate::presence::holiday_of(&lock(&core.model), home)
        .0
        .and_then(|h| h.event);
    let Some(e) = e else { return };
    let now = now_ms();
    let found = cal::whole_items(
        core,
        home,
        std::slice::from_ref(&e.calendar),
        now - crate::calendar::BACK,
        now + crate::calendar::AHEAD,
    )
    .into_iter()
    .find(|i| i.event == e.event);
    if let Some(i) = found {
        follow_seen(core, home, &i);
    }
}

/// What the home's holiday says of its event to a reader (api.md, "What
/// the holiday says of its event"): the calendar and the event to one who
/// sees the calendar at `busy` or above, its title at `titles` or above
/// (as the event was last seen), nothing to anyone else.
pub fn holiday_event_json(
    m: &Model,
    home: &str,
    person: Option<&str>,
    e: &HolidayEvent,
) -> Option<serde_json::Value> {
    let sharing = cal::sharing_of(m, &e.calendar);
    let v = cal::viewer(m, home, person);
    if cal::level_of(m, home, &sharing, &e.calendar, &v) == crate::calendar::Level::Hidden {
        return None;
    }
    let mut out = serde_json::json!({ "calendar": e.calendar, "event": e.event, "automatic": e.automatic });
    let title = e
        .seen
        .as_ref()
        .and_then(|i| crate::calendar::seen(&v, Surface::App, i))
        .filter(|i| i.detail >= Detail::Titles)
        .and_then(|i| i.title);
    if let Some(t) = title {
        out["title"] = serde_json::json!(t);
    }
    Some(out)
}

/// The questions kept about a home, for tests.
#[cfg(test)]
pub(crate) fn questions_of(core: &Core, home: &str) -> Vec<Question> {
    lock(&core.auto)
        .holiday
        .list
        .iter()
        .filter(|q| q.home == home)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_day_before_at_nine_when_it_is_not_too_soon() {
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let first = homesm_base::time::days_from_civil(2026, 8, 3);
        let asked = tz.at_day_time(first - 20, 10 * 3600);
        assert_eq!(
            again_at(&tz, first, asked),
            Some(tz.at_day_time(first - 1, AGAIN_AT))
        );
        // Asked the evening before: no second question.
        assert_eq!(again_at(&tz, first, tz.at_day_time(first - 1, 0)), None);
        assert_eq!(span(first, first), None);
        assert_eq!(span(first, first + 120), Some((first, first + 89, true)));
    }
}
