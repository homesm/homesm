//! Calendars in the engine (rules.md, "Calendars in rules"): who each rule
//! reads calendars as, the planner that makes every moment of every
//! calendar trigger a timer of the home's rules (read by
//! [`Engine::next_wake`]), catch-up after a restart, the durable fired
//! mark, the store's own changes, the write cap, the preview of the next
//! 14 days and Try with this event.
//!
//! Each calendar trigger keeps the moments due at its next instant (all of
//! them, so two events at 08:00 both run) and one timer for that instant.
//! It is planned again when it fires, when its calendars change
//! ([`Engine::calendars_changed`]) and when day types change
//! ([`Engine::day_types_changed`]). Nothing polls.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, weekday};
use serde_json::{Map, Value, json};

use super::{Engine, Facts, Start, Sub, TrigState};
use crate::calendar::{
    self as cal, CalInfo, CalItem, DayType, Detail, FiredMark, Marks, Planned, Reader, StoreChange,
};
use crate::doc::{self, CalendarTrigger, DayPick, Document, ModeKind, Moment, When};
use crate::value::CalFacts;
use crate::{DocKind, Home};

/// After a start, the moments that passed while the core was stopped are
/// looked for while calendars come in: for this long. A synced calendar's
/// index comes from its module shortly after the core starts.
pub(crate) const STARTUP_MS: i64 = 2 * MINUTE;
/// Moments a trigger keeps for its next instant, at most.
const MAX_DUE: usize = 200;
/// Days a time trigger with day types looks ahead for its next day.
const DAY_TYPE_DAYS: i64 = 400;
/// Texts a run keeps to leave them out of its trace's notes.
const MAX_TEXTS: usize = 64;

/// A moment due, with the item it is of (none for busy, free and day type).
type Due = (Planned, Option<CalItem>);

/// What the engine keeps for calendars.
#[derive(Default)]
pub(crate) struct CalState {
    /// Who saved each rule and routine, by type and id: it reads calendars
    /// at that person's level.
    savers: HashMap<(DocKind, String), Option<String>>,
    /// The moments fired in the last 48 hours, with when they were fired.
    fired: BTreeMap<FiredMark, i64>,
    /// Where the marks are written durably.
    marks: Option<Box<dyn Marks>>,
    /// When the core started.
    pub(crate) started: Option<i64>,
    /// The events each rule wrote in the last hour.
    writes: HashMap<String, VecDeque<i64>>,
    /// Each calendar trigger's moments at its next instant, by rule and
    /// trigger, with their items.
    due: HashMap<(String, u8), Vec<Due>>,
    /// Moments a trigger skipped after a restart (`catch_up: skip`), already
    /// traced, so that a plan made again does not trace them twice.
    skipped: BTreeSet<FiredMark>,
}

/// The reader of a document from the savers kept.
pub(crate) fn reader_for(state: &CalState, kind: DocKind, id: &str, protected: bool) -> Reader {
    Reader {
        person: state.savers.get(&(kind, id.to_owned())).cloned().flatten(),
        trusted_only: protected,
    }
}

/// A rule with a calendar trigger runs in `queue` when it names no mode, so
/// that two events at 08:00 both run.
pub(crate) fn default_mode(doc: &Document) -> ModeKind {
    match doc {
        Document::Rule(r) if r.when.iter().any(|t| matches!(t.what, When::Calendar(_))) => ModeKind::Queue,
        _ => ModeKind::Ignore,
    }
}

/// A run's facts as a saved run keeps them: no calendar text.
pub(crate) fn saved_facts(f: &Facts) -> Facts {
    let mut f = f.clone();
    if let Some(c) = &f.calendar {
        f.calendar = Some(Box::new(c.without_text()));
    }
    f
}

/// Reads a restored run's calendar item again, at its reader's level.
pub(crate) fn refill_facts(home: &dyn Home, reader: &Reader, f: &mut Facts) {
    let Some(c) = f.calendar.as_mut() else { return };
    if let Some(item) = home.calendar_item(reader, &c.item.calendar, &c.item.occurrence) {
        c.calendar_name = home.calendar_info(reader, &item.calendar).map(|i| i.name);
        c.item = item;
    }
}

/// Keeps texts a run read, at most [`MAX_TEXTS`].
pub(crate) fn keep_texts(kept: &mut Vec<String>, texts: Vec<String>) {
    for t in texts {
        if kept.len() >= MAX_TEXTS {
            break;
        }
        if !kept.contains(&t) {
            kept.push(t);
        }
    }
}

/// The next instant after `now` at a local time of day on the days a time
/// trigger names: a weekday listed, or a day type listed that holds for the
/// home that day (the home's own reader).
pub(crate) fn next_time_on_days(
    home: &dyn Home,
    now: i64,
    secs: u32,
    days: Option<&[DayPick]>,
) -> Option<i64> {
    let tz = home.time_zone();
    let Some(days) = days else {
        return crate::timing::next_time_of_day(&tz, now, secs, None);
    };
    let weeks: Vec<doc::Weekday> = days
        .iter()
        .filter_map(|d| match d {
            DayPick::Week(w) => Some(*w),
            DayPick::Type(_) => None,
        })
        .collect();
    let types: Vec<DayType> = days
        .iter()
        .filter_map(|d| match d {
            DayPick::Type(t) => Some(*t),
            DayPick::Week(_) => None,
        })
        .collect();
    if types.is_empty() {
        return crate::timing::next_time_of_day(&tz, now, secs, Some(&weeks));
    }
    let today = tz.local_day(now);
    let reader = Reader::default();
    for d in today - 1..=today + DAY_TYPE_DAYS {
        let by_week = weeks.iter().any(|w| w.number() == weekday(d));
        let ok = by_week || {
            let holding = home.day_types(&reader, d, None);
            types.iter().any(|t| holding.contains(t))
        };
        if !ok {
            continue;
        }
        let t = tz.at_day_time(d, secs);
        if t > now {
            return Some(t);
        }
    }
    None
}

/// The moment kinds that a plan makes, and their occurrence ids.
fn moment_occurrence(t: &CalendarTrigger, who: &str, at: i64) -> String {
    match t.moment {
        Moment::DayType => format!("{who}~{}", at.div_euclid(DAY)),
        _ => format!("{who}~{at}"),
    }
}

impl Engine {
    // --- who reads

    /// The person who saved a rule or routine, as the core keeps it: it
    /// reads calendars at that person's level. A rule nobody saved reads
    /// home calendars at the level they give everyone and personal ones not
    /// at all.
    pub fn set_saver(&mut self, kind: DocKind, id: &str, person: Option<String>) {
        self.cal.savers.insert((kind, id.to_owned()), person);
    }

    /// Who a rule or routine reads calendars as.
    pub(crate) fn reader_of(&self, kind: DocKind, id: &str) -> Reader {
        reader_for(&self.cal, kind, id, self.is_protected(kind, id))
    }

    /// As [`Engine::put`], for a document `person` saves: checked with that
    /// person's calendars and levels.
    pub fn put_as(
        &mut self,
        doc: Value,
        home: &dyn Home,
        now: i64,
        person: Option<String>,
    ) -> Result<Document, Vec<crate::Problem>> {
        let reader = Reader {
            person: person.clone(),
            trusted_only: false,
        };
        let lookup = |k: DocKind, id: &str| self.docs.get(&(k, id.to_owned())).and_then(|e| e.doc.clone());
        let parsed = crate::check::check_as(&doc, home, &lookup, &reader)?;
        self.set_saver(parsed.kind(), parsed.id(), person);
        self.put(doc, home, now)
    }

    /// As [`Engine::check`], for a document `person` saves.
    pub fn check_as(
        &self,
        doc: &Value,
        home: &dyn Home,
        person: Option<String>,
    ) -> Result<Document, Vec<crate::Problem>> {
        let lookup = |k: DocKind, id: &str| self.docs.get(&(k, id.to_owned())).and_then(|e| e.doc.clone());
        crate::check::check_as(
            doc,
            home,
            &lookup,
            &Reader {
                person,
                trusted_only: false,
            },
        )
    }

    /// The readers of the home's rules that watch the stores' changes
    /// (`added`, `changed`, `removed`): the core gives a [`StoreChange`]'s
    /// item as each of them sees it.
    pub fn calendar_readers(&self) -> Vec<Reader> {
        let mut out: Vec<Reader> = Vec::new();
        for ((kind, id), e) in &self.docs {
            let Some(Document::Rule(r)) = e.doc.as_deref() else {
                continue;
            };
            if !r.enabled || !e.problems.is_empty() {
                continue;
            }
            let watches = r
                .when
                .iter()
                .any(|t| matches!(&t.what, When::Calendar(c) if !c.timed()));
            if watches {
                let rd = self.reader_of(*kind, id);
                if !out.contains(&rd) {
                    out.push(rd);
                }
            }
        }
        out
    }

    // --- fired marks

    /// Where the fired marks are written durably, before a run's first step.
    pub fn set_marks(&mut self, marks: Box<dyn Marks>) {
        self.cal.marks = Some(marks);
    }

    /// The marks the core kept, read at start: a moment marked does not fire
    /// again.
    pub fn restore_marks(&mut self, marks: Vec<(FiredMark, i64)>, now: i64) {
        for (m, at) in marks {
            if m.planned > now - cal::FIRED_KEPT_MS {
                self.cal.fired.insert(m, at);
            }
        }
        self.prune_marks(now);
    }

    /// The marks kept now, oldest planned first.
    pub fn fired_marks(&self) -> Vec<(FiredMark, i64)> {
        self.cal.fired.iter().map(|(m, at)| (m.clone(), *at)).collect()
    }

    fn prune_marks(&mut self, now: i64) {
        self.cal.fired.retain(|m, _| m.planned > now - cal::FIRED_KEPT_MS);
        while self.cal.fired.len() > cal::MAX_FIRED {
            // The one planned earliest goes first.
            let Some(first) = self.cal.fired.keys().min_by_key(|m| m.planned).cloned() else {
                break;
            };
            self.cal.fired.remove(&first);
        }
        self.cal.skipped.retain(|m| m.planned > now - cal::FIRED_KEPT_MS);
    }

    // --- planning

    /// The core started: moments that passed while it was stopped follow
    /// each trigger's catch-up from now on.
    pub(crate) fn cal_started(&mut self, home: &dyn Home, now: i64) {
        self.cal.started = Some(now);
        self.replan_calendars(home, now, None, false);
    }

    /// Calendars changed in the index (their items came, changed or went, a
    /// sync, the new day at midnight): every calendar trigger that watches
    /// one of them is planned again, and every expression that reads
    /// calendars is evaluated again. A change fires nothing by itself.
    pub fn calendars_changed(&mut self, home: &dyn Home, now: i64, calendars: &[String]) {
        self.plan_changed();
        self.replan_calendars(home, now, Some(calendars), false);
        self.reeval_calendar_readers(home, now);
        self.pump(home, now);
    }

    /// The day types may have changed (holiday areas or the kinds that count
    /// as days off, the home's holiday, a calendar marked days off or
    /// vacation): day type triggers, time triggers on day types and
    /// expressions that read day types are worked out again.
    pub fn day_types_changed(&mut self, home: &dyn Home, now: i64) {
        self.plan_changed();
        self.replan_calendars(home, now, None, true);
        let keys: Vec<(DocKind, String)> = self.docs.keys().cloned().collect();
        for (k, id) in keys {
            self.refresh_times(home, now, k, &id);
        }
        self.reeval_calendar_readers(home, now);
        self.pump(home, now);
    }

    fn reeval_calendar_readers(&mut self, home: &dyn Home, now: i64) {
        let readers = self.index.calendars.clone();
        for sub in readers {
            match sub {
                Sub::Trig(rule, i) => self.reeval_trigger(home, now, &rule, i, None),
                Sub::Run(key, fi) => self.reeval_run(home, now, key, fi),
            }
        }
    }

    fn replan_calendars(&mut self, home: &dyn Home, now: i64, calendars: Option<&[String]>, day_types: bool) {
        let mut todo: Vec<(String, u8, String, CalendarTrigger)> = Vec::new();
        for ((kind, id), e) in &self.docs {
            if *kind != DocKind::Rule || e.trig.is_empty() {
                continue;
            }
            let Some(Document::Rule(r)) = e.doc.as_deref() else {
                continue;
            };
            for (i, t) in r.when.iter().enumerate() {
                let When::Calendar(c) = &t.what else { continue };
                if !c.timed() {
                    continue;
                }
                let touched = match (calendars, &c.calendars) {
                    _ if day_types => c.moment == Moment::DayType,
                    (None, _) => true,
                    (Some(_), _) if c.moment == Moment::DayType => true,
                    (Some(changed), Some(watched)) => watched.iter().any(|w| changed.contains(w)),
                    (Some(_), None) => true,
                };
                if touched {
                    todo.push((id.clone(), i as u8, t.id.clone(), c.as_ref().clone()));
                }
            }
        }
        for (rule, i, tid, c) in todo {
            self.cal_plan(home, now, &rule, i, &tid, &c);
            self.rearm_trig(&rule, i);
        }
    }

    /// The items a trigger watches, as its rule's reader sees them, one per
    /// event: a copy of a HomeSM event has no moments of its own, and an
    /// event two of the watched calendars hold (one UID) counts for the
    /// calendar that comes first in the reader's order.
    fn watched_items(
        &self,
        home: &dyn Home,
        reader: &Reader,
        t: &CalendarTrigger,
        rule: &str,
        from: i64,
        to: i64,
    ) -> Vec<CalItem> {
        let cals: Vec<String> = t.calendars.clone().unwrap_or_default();
        let mut items = home.calendar_items(reader, &cals, from, to);
        items.truncate(cal::MAX_PLANNED_ITEMS);
        let order: HashMap<String, u32> = home
            .calendars(reader)
            .into_iter()
            .map(|c| (c.id, c.order))
            .collect();
        items.retain(|i| !i.copy && cal::passes(t, i, rule));
        fold_uids(&mut items, &order);
        items
    }

    /// Every moment a trigger has from `from` to `to`, as its rule's
    /// reader sees the calendars: (planned, item).
    fn moments_between(
        &self,
        home: &dyn Home,
        reader: &Reader,
        rule: &str,
        t: &CalendarTrigger,
        from: i64,
        to: i64,
    ) -> Vec<(Planned, Option<CalItem>)> {
        let tz = home.time_zone();
        let mut out: Vec<(Planned, Option<CalItem>)> = Vec::new();
        match t.moment {
            Moment::Starts | Moment::Ends | Moment::Day | Moment::Reminder => {
                // Every item whose moment can fall in the stretch: the index
                // holds a day back to 37 days ahead.
                let items = self.watched_items(
                    home,
                    reader,
                    t,
                    rule,
                    from - cal::MAX_OFFSET_AFTER_MS - DAY,
                    to + cal::MAX_OFFSET_BEFORE_MS + DAY,
                );
                for item in items {
                    for at in cal::event_moments(t, &item, &tz) {
                        if at >= from && at <= to {
                            out.push((
                                Planned {
                                    at,
                                    occurrence: item.occurrence.clone(),
                                    calendar: item.calendar.clone(),
                                    moment: t.moment,
                                },
                                Some(item.clone()),
                            ));
                        }
                    }
                }
            }
            Moment::Busy | Moment::Free => {
                let Some(person) = t.person.as_deref() else {
                    return out;
                };
                let gap = t
                    .gap
                    .as_deref()
                    .and_then(homesm_base::time::parse_duration)
                    .unwrap_or(0);
                let mut all = CalendarTrigger {
                    moment: Moment::Starts,
                    calendars: t.calendars.clone(),
                    status: Some(vec![cal::Status::Confirmed, cal::Status::Tentative]),
                    skip: Some(doc::Skip::None),
                    ..CalendarTrigger::default()
                };
                all.calendars = t.calendars.clone();
                let items = self.watched_items(home, reader, &all, rule, from - DAY, to + DAY);
                let stretches = cal::busy_stretches(&items, person, gap);
                for at in cal::stretch_moments(&stretches, t.moment == Moment::Busy) {
                    if at >= from && at <= to {
                        out.push((
                            Planned {
                                at,
                                occurrence: moment_occurrence(t, person, at),
                                calendar: String::new(),
                                moment: t.moment,
                            },
                            None,
                        ));
                    }
                }
            }
            Moment::DayType => {
                let who = t.person.as_deref();
                let first = tz.local_day(from);
                let last = tz.local_day(to).min(first + cal::DAY_TYPE_SEARCH_DAYS);
                let mut before = cal::day_type_of(&home.day_types(reader, first - 1, who));
                for d in first..=last {
                    let now_type = cal::day_type_of(&home.day_types(reader, d, who));
                    let at = cal::midnight(&tz, d);
                    if now_type != before && t.to.is_none_or(|w| w == now_type) && at >= from && at <= to {
                        out.push((
                            Planned {
                                at,
                                occurrence: moment_occurrence(t, who.unwrap_or("home"), at),
                                calendar: now_type.as_str().to_owned(),
                                moment: t.moment,
                            },
                            None,
                        ));
                    }
                    before = now_type;
                }
            }
            Moment::Added | Moment::Changed | Moment::Removed => {}
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn mark_of(rule: &str, trigger: &str, p: &Planned) -> FiredMark {
        FiredMark {
            rule: rule.to_owned(),
            trigger: trigger.to_owned(),
            occurrence: p.occurrence.clone(),
            moment: p.moment,
            planned: p.at,
        }
    }

    /// A rule went (or is saved again): the moments it kept go with it.
    pub(crate) fn cal_forget(&mut self, rule: &str) {
        self.cal.due.retain(|(r, _), _| r != rule);
    }

    /// Plans a calendar trigger's next moments: the earliest instant after
    /// `now` that has moments not yet fired, and, while the core has just
    /// started, the moments that passed while it was stopped or before
    /// their calendar came in, by the trigger's catch-up. Moments that were
    /// due and have not run yet (a calendar's change came after their
    /// instant, before their timer's turn) stay due and run now.
    pub(crate) fn cal_plan(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        i: u8,
        tid: &str,
        t: &CalendarTrigger,
    ) {
        self.plan_changed();
        let key = (rule.to_owned(), i);
        let was_due = self.cal.due.remove(&key).unwrap_or_default();
        if let Some(s) = self.trig_state(rule, i) {
            s.next_at = None;
        }
        if !t.timed() {
            return;
        }
        let mut late: Vec<(Planned, Option<CalItem>)> = Vec::new();
        let mut kept: BTreeSet<FiredMark> = BTreeSet::new();
        for (p, item) in was_due {
            let mark = Self::mark_of(rule, tid, &p);
            if p.at <= now && !self.cal.fired.contains_key(&mark) && kept.insert(mark) {
                late.push((p, item));
            }
        }
        let reader = self.reader_of(DocKind::Rule, rule);
        // Moments that passed while the core was stopped: from the start, back
        // as far as the longest catch-up, while calendars still come in.
        let started = self.cal.started.filter(|s| now - *s <= STARTUP_MS);
        let from = match started {
            Some(s) => s - cal::MAX_CATCH_UP_MS,
            None => now + 1,
        };
        let to = now + cal::HORIZON_AHEAD_MS;
        let all = self.moments_between(home, &reader, rule, t, from, to);
        let mut next: Vec<(Planned, Option<CalItem>)> = Vec::new();
        for (p, item) in all {
            let mark = Self::mark_of(rule, tid, &p);
            if self.cal.fired.contains_key(&mark) || self.cal.skipped.contains(&mark) || kept.contains(&mark)
            {
                continue;
            }
            if p.at <= now {
                // While the core has just started: what passed before the
                // start, and what passed after it before its calendar came
                // in (a synced calendar's index follows the start). A moment
                // that fired since the start has its mark.
                let Some(s) = started else { continue };
                let when = if p.at < s {
                    "while HomeSM was stopped"
                } else {
                    "after HomeSM started, before its calendar came in"
                };
                match t.catch_up_ms() {
                    Some(within) if now - p.at <= within => late.push((p, item)),
                    Some(_) => {}
                    None => {
                        self.cal.skipped.insert(mark);
                        let facts = self.cal_facts(home, &reader, tid, &p, item.as_ref(), now);
                        let why = format!(
                            "its moment at {} passed {when}, and the trigger skips such moments (catch_up skip)",
                            format_rfc3339(p.at)
                        );
                        self.ignored(now, DocKind::Rule, rule, &facts, None, &why);
                    }
                }
                continue;
            }
            match next.first() {
                Some((n, _)) if n.at < p.at => break,
                _ => {}
            }
            if next.len() < MAX_DUE {
                next.push((p, item));
            }
        }
        let (at, due) = if late.is_empty() {
            (next.first().map(|(p, _)| p.at), next)
        } else {
            (Some(now), late)
        };
        if let Some(s) = self.trig_state(rule, i) {
            s.next_at = at;
        }
        if !due.is_empty() {
            self.cal.due.insert(key, due);
        }
    }

    /// A calendar trigger's timer came: each moment due fires, once, and the
    /// trigger is planned again.
    pub(crate) fn cal_wake(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        i: u8,
        tid: &str,
        t: &CalendarTrigger,
    ) {
        let due = self.cal.due.remove(&(rule.to_owned(), i)).unwrap_or_default();
        let reader = self.reader_of(DocKind::Rule, rule);
        let started = self.cal.started;
        for (p, item) in due {
            if p.at > now {
                continue;
            }
            let mark = Self::mark_of(rule, tid, &p);
            if self.cal.fired.contains_key(&mark) {
                continue;
            }
            self.write_mark(mark, now);
            let mut facts = self.cal_facts(home, &reader, tid, &p, item.as_ref(), now);
            let when = match started {
                Some(s) if p.at < s => Some("while HomeSM was stopped"),
                Some(s) if now - s <= STARTUP_MS => Some("after HomeSM started, before its calendar came in"),
                _ => None,
            };
            if p.at < now - MINUTE
                && let Some(when) = when
            {
                let within = t.catch_up_ms().unwrap_or(0);
                facts.extra.insert(
                    "catch_up".into(),
                    json!(format!(
                        "late by {}: its moment passed {when}, and the trigger runs such moments late within {} (catch_up late)",
                        crate::value::duration_words(now - p.at),
                        crate::value::duration_words(within)
                    )),
                );
            }
            let f = super::next::Firing {
                trigger: i as usize,
                moment: p.at,
                best: None,
            };
            if !self.skip_firing(home, now, rule, &f, &facts) {
                self.fire(home, now, rule, i, facts, None);
            }
        }
        self.cal_plan(home, now, rule, i, tid, t);
        self.rearm_trig(rule, i);
    }

    /// Writes a fired mark: durably, through the core, before the run's
    /// first step; then it is kept here too.
    fn write_mark(&mut self, mark: FiredMark, now: i64) {
        if !self.replay
            && let Some(m) = self.cal.marks.as_mut()
            && let Err(e) = m.write(&mark)
        {
            // The run goes on: a mark that could not be written may let it run
            // twice after a crash, which the log says.
            let _ = e;
        }
        self.cal.fired.insert(mark, now);
        self.prune_marks(now);
    }

    /// The facts of a moment, at the reader's level.
    fn cal_facts(
        &self,
        home: &dyn Home,
        reader: &Reader,
        tid: &str,
        p: &Planned,
        item: Option<&CalItem>,
        now: i64,
    ) -> Facts {
        let mut extra = Map::new();
        let mut facts = Facts {
            id: Some(tid.to_owned()),
            at: now,
            event: Some(p.moment.as_str().to_owned()),
            ..Facts::default()
        };
        match p.moment {
            Moment::Busy | Moment::Free | Moment::DayType => {
                let who = p.occurrence.split('~').next().unwrap_or_default();
                if doc::is_person(who) {
                    facts.person = Some(who.to_owned());
                }
                extra.insert("planned".into(), json!(format_rfc3339(p.at)));
                if p.moment == Moment::DayType {
                    extra.insert("day_type".into(), json!(p.calendar));
                    facts.value = Some(crate::value::Val::Opt(p.calendar.clone()));
                }
            }
            _ => {}
        }
        if let Some(item) = item {
            let info = home.calendar_info(reader, &item.calendar);
            if doc::is_device(&item.calendar) {
                facts.device = Some(item.calendar.clone());
                facts.device_name = info.as_ref().map(|i| i.name.clone());
                facts.part = Some("main".into());
            }
            facts.calendar = Some(Box::new(CalFacts {
                item: item.clone(),
                calendar_name: info.map(|i| i.name),
                moment: p.moment,
                planned: p.at,
                fields: Vec::new(),
            }));
        }
        facts.extra = extra;
        facts
    }

    // --- the stores' changes

    /// A calendar's store took a change: `added`, `changed` and `removed`
    /// triggers fire for it, at each rule's reader's level, with its cause,
    /// so that the chain of 8 and the guard against a rule starting itself
    /// hold for calendars too.
    pub fn on_calendar_change(&mut self, home: &dyn Home, now: i64, change: &StoreChange) {
        self.plan_changed();
        let mut todo: Vec<(String, u8, String, CalendarTrigger)> = Vec::new();
        for ((kind, id), e) in &self.docs {
            if *kind != DocKind::Rule || e.trig.is_empty() || !e.problems.is_empty() {
                continue;
            }
            let Some(Document::Rule(r)) = e.doc.as_deref() else {
                continue;
            };
            if !r.enabled {
                continue;
            }
            for (i, t) in r.when.iter().enumerate() {
                if let When::Calendar(c) = &t.what
                    && c.moment == change.moment.as_moment()
                {
                    todo.push((id.clone(), i as u8, t.id.clone(), c.as_ref().clone()));
                }
            }
        }
        for (rule, i, tid, t) in todo {
            let reader = self.reader_of(DocKind::Rule, &rule);
            let Some(item) = change
                .seen
                .iter()
                .find(|(r, _)| *r == reader)
                .and_then(|(_, item)| item.clone())
            else {
                continue;
            };
            if item.copy || !cal::passes(&t, &item, &rule) {
                continue;
            }
            // `changed` only for the fields named, of those the reader sees.
            let fields: Vec<String> = change
                .fields
                .iter()
                .filter(|f| cal::visible_field(f, item.detail))
                .cloned()
                .collect();
            if change.moment == crate::StoreMoment::Changed {
                if fields.is_empty() {
                    continue;
                }
                if let Some(want) = &t.fields
                    && !want.iter().any(|w| fields.contains(w))
                {
                    continue;
                }
            }
            // An event two watched calendars hold fires once, for the first.
            if let Some(uid) = &item.uid
                && self.held_earlier(home, &reader, &t, &item, uid)
            {
                continue;
            }
            let p = Planned {
                at: now,
                occurrence: item.occurrence.clone(),
                calendar: item.calendar.clone(),
                moment: t.moment,
            };
            let mut facts = self.cal_facts(home, &reader, &tid, &p, Some(&item), now);
            if let Some(c) = facts.calendar.as_mut() {
                c.fields = fields;
            }
            self.fire(home, now, &rule, i, facts, change.cause.clone());
        }
        self.pump(home, now);
    }

    /// Whether another calendar the trigger watches, earlier in the reader's
    /// order, holds the same event (one UID).
    fn held_earlier(
        &self,
        home: &dyn Home,
        reader: &Reader,
        t: &CalendarTrigger,
        item: &CalItem,
        uid: &str,
    ) -> bool {
        let order: HashMap<String, u32> = home
            .calendars(reader)
            .into_iter()
            .map(|c| (c.id, c.order))
            .collect();
        let mine = order.get(&item.calendar).copied().unwrap_or(u32::MAX);
        let cals = t.calendars.clone().unwrap_or_default();
        home.calendar_items(reader, &cals, item.starts, item.ends.max(item.starts + 1))
            .iter()
            .any(|o| {
                o.calendar != item.calendar
                    && o.uid.as_deref() == Some(uid)
                    && order.get(&o.calendar).copied().unwrap_or(u32::MAX) < mine
            })
    }

    // --- writes

    /// Whether a rule may write one more event now: at most 20 an hour.
    /// Counts the write when it may.
    pub(crate) fn may_write(&mut self, rule: &str, now: i64) -> Result<(), String> {
        let w = self.cal.writes.entry(rule.to_owned()).or_default();
        while w.front().is_some_and(|t| *t <= now - HOUR) {
            w.pop_front();
        }
        if w.len() >= cal::WRITES_PER_HOUR {
            return Err(format!(
                "the rule wrote {} events in the last hour, the most it may",
                cal::WRITES_PER_HOUR
            ));
        }
        w.push_back(now);
        Ok(())
    }

    /// Checks a run's command to a calendar before it is sent: the rule's
    /// saver may change that calendar, a synced one's account gave the
    /// permission to write, and the rule has writes left this hour.
    pub(crate) fn calendar_write(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        devices: &[String],
    ) -> Result<(), String> {
        let Some(run) = self.runs.get(&key) else {
            return Ok(());
        };
        let (reader, rule, kind) = (run.reader.clone(), run.doc_id.clone(), run.kind);
        // Its saver left the home: its calendar steps stop (rule health
        // says so, `calendar_steps_stopped`).
        if let Some(p) = &reader.person
            && home.person(p).is_none()
        {
            return Err(format!(
                "calendar_steps_stopped: {p}, who saved the rule, left the home; its calendar steps do not run"
            ));
        }
        for d in devices {
            let Some(c) = home.calendar_info(&reader, d) else {
                return Err(format!("{d} is not a calendar the rule may change"));
            };
            if !c.writable {
                return Err(format!(
                    "whoever saved the rule may not change the events of {}",
                    c.name
                ));
            }
            if c.synced && !c.account_writes {
                return Err(format!(
                    "{}'s account has not given the permission to write; a rule cannot ask for it",
                    c.name
                ));
            }
        }
        if !self.runs.get(&key).is_some_and(|r| r.dry)
            && let Some(root) = self
                .runs
                .get(&key)
                .and_then(|r| root_rule(kind, &rule, &r.lineage))
        {
            self.may_write(&root, now)?;
        }
        Ok(())
    }

    /// A step that sends text starts working its texts out: what it reads
    /// of calendars from now on is its own.
    pub(crate) fn begin_sink(&mut self, key: u64) {
        if let Some(r) = self.runs.get_mut(&key) {
            r.step_reads.clear();
            r.step_lists.clear();
        }
    }

    /// The check against sending calendar text again at each run, against the
    /// recipients the step has then (rules.md, "Levels"). It covers every
    /// text a calendar gave the run: the event that started it (its title
    /// or place in the texts, or any of its facts the step's texts read),
    /// what the step's own texts read (`events()`, `next_event()`,
    /// `calendar_has()`), and the titles read before that the texts hold.
    /// Each needs its level: `titles` for a title or place, `busy` for a time
    /// or whether there is an event. To people besides the rule's saver: the
    /// calendar is no one else's personal calendar (for a title or place)
    /// and each of them sees it at that level. To a speaker: a personal
    /// calendar whose owner lets speakers say it, or a home calendar the
    /// household as a whole (`levels.others`) sees at that level. Out of the
    /// home (a chat, an AI model, a web service): the saver's own personal
    /// calendar, or a home calendar the household as a whole sees at that
    /// level. Holiday layers are everyone's. Why not, when not.
    pub(crate) fn calendar_sink(
        &self,
        home: &dyn Home,
        key: u64,
        texts: &[&str],
        sink: Sink,
    ) -> Option<String> {
        let run = self.runs.get(&key)?;
        let holds = |t: &str| t.chars().count() >= 2 && texts.iter().any(|x| x.contains(t));
        let mut sources: Vec<(String, Detail)> = Vec::new();
        if let Some(c) = &run.facts.calendar
            && [&c.item.title, &c.item.place]
                .into_iter()
                .flatten()
                .any(|t| holds(t))
        {
            sources.push((c.item.calendar.clone(), Detail::Titles));
        }
        for r in &run.step_reads {
            sources.push((r.calendar.clone(), r.need));
        }
        for r in &run.cal_reads {
            if r.text.as_deref().is_some_and(holds) {
                sources.push((r.calendar.clone(), r.need));
            }
        }
        sources.sort();
        sources.dedup();
        let saver = run.reader.person.as_deref();
        let plain = Reader {
            person: run.reader.person.clone(),
            trusted_only: false,
        };
        let level_of = |r: &Reader, c: &str| home.calendar_info(r, c).and_then(|i| i.level);
        for (c, need) in sources {
            let Some(info) = home.calendar_info(&plain, &c) else {
                continue;
            };
            if info.layer {
                continue;
            }
            let someone_else = info.owner.is_some() && info.owner.as_deref() != saver;
            let household = || level_of(&Reader::default(), &c).is_some_and(|l| l >= need);
            let ok = match sink {
                Sink::People(people) => people.iter().filter(|p| Some(p.as_str()) != saver).all(|p| {
                    !(someone_else && need >= Detail::Titles)
                        && level_of(&Reader::person(p.clone()), &c).is_some_and(|l| l >= need)
                }),
                Sink::Speaker if info.owner.is_some() => info.speakers,
                Sink::Away if info.owner.is_some() => !someone_else,
                Sink::Speaker | Sink::Away => household(),
                // Into the calendar it came from it goes nowhere new.
                Sink::Calendars(targets) if targets.iter().all(|t| *t == c) => true,
                Sink::Calendars(_) if info.owner.is_some() => !someone_else,
                // Whoever sees a calendar it writes to at that level sees
                // this one so too.
                Sink::Calendars(targets) => std::iter::once(Reader::default())
                    .chain(home.person_ids().into_iter().map(Reader::person))
                    .all(|r| {
                        let reads_target = targets
                            .iter()
                            .filter(|t| **t != c)
                            .any(|t| level_of(&r, t).is_some_and(|l| l >= need));
                        !reads_target || level_of(&r, &c).is_some_and(|l| l >= need)
                    }),
            };
            if !ok {
                return Some(format!(
                    "calendar_text: this would send text of {} where someone may not see it",
                    info.name
                ));
            }
        }
        self.list_sink(home, run, &holds, sink)
    }

    /// The same check for what `list_items()` read (rules.md, "Levels"): a
    /// list's items go to a person only when they see that list, and to a
    /// speaker, a calendar or out of the home only when everyone who lives
    /// in the home does. It covers the lists the step's own texts read and
    /// those read before whose text the texts hold.
    fn list_sink(
        &self,
        home: &dyn Home,
        run: &super::Run,
        holds: &dyn Fn(&str) -> bool,
        sink: Sink,
    ) -> Option<String> {
        let mut lists: Vec<&str> = run.step_lists.iter().map(|r| r.list.as_str()).collect();
        lists.extend(
            run.list_reads
                .iter()
                .filter(|r| holds(&r.text))
                .map(|r| r.list.as_str()),
        );
        lists.sort_unstable();
        lists.dedup();
        let saver = run.reader.person.as_deref();
        for list in lists {
            let ok = match sink {
                Sink::People(people) => people
                    .iter()
                    .filter(|p| Some(p.as_str()) != saver)
                    .all(|p| home.list_seen(Some(p.as_str()), list) != Some(false)),
                Sink::Speaker | Sink::Away | Sink::Calendars(_) => home.list_seen(None, list) != Some(false),
            };
            if !ok {
                let name = home.device(list).map_or_else(|| list.to_owned(), |d| d.name);
                return Some(format!(
                    "list_text: this would send what {name} holds where someone may not see it"
                ));
            }
        }
        None
    }

    /// A note of a run's trace with the calendar text it read left out: the
    /// event's title and place stand as references the core fills in at the
    /// reader's level, any other calendar text as "(private event)".
    pub(crate) fn redact(&self, key: u64, note: String) -> String {
        let Some(run) = self.runs.get(&key) else {
            return note;
        };
        let mut note = note;
        if let Some(c) = &run.facts.calendar {
            for (text, marker) in [(&c.item.title, "{event_title}"), (&c.item.place, "{event_place}")] {
                if let Some(t) = text.as_deref().filter(|t| !t.is_empty()) {
                    note = note.replace(t, marker);
                }
            }
        }
        for t in &run.cal_texts {
            if t.chars().count() >= 2 {
                note = note.replace(t.as_str(), cal::PRIVATE_EVENT);
            }
        }
        note
    }

    /// An `event` trigger on a calendar: the facts of its event as the
    /// rule's reader sees it, and no text of it in the trace's data.
    pub(crate) fn calendar_event_facts(
        &self,
        home: &dyn Home,
        reader: &Reader,
        facts: &mut Facts,
        device: &str,
        data: &std::collections::BTreeMap<String, homesm_base::Data>,
    ) {
        if let Some(Value::Object(d)) = facts.extra.get_mut("data") {
            for k in ["text", "place", "people", "tags"] {
                d.remove(k);
            }
        }
        let occurrence = data.get("occurrence").and_then(|d| d.as_str()).map(str::to_owned);
        let Some(occurrence) = occurrence else { return };
        let Some(item) = home.calendar_item(reader, device, &occurrence) else {
            return;
        };
        let name = home.calendar_info(reader, device).map(|i| i.name);
        facts.calendar = Some(Box::new(CalFacts {
            planned: facts.at,
            moment: Moment::Starts,
            item,
            calendar_name: name,
            fields: Vec::new(),
        }));
    }

    // --- the preview and Try with this event

    /// When a saved rule's calendar triggers would fire from `now` for
    /// `days` (at most 14), at most 200 moments, read at the lower of the
    /// levels of the rule's saver and `asker`: (trigger id, planned, title).
    /// True when there were more.
    pub fn moments(
        &self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        days: i64,
        asker: &Reader,
    ) -> (Vec<(String, Planned, Option<String>)>, bool) {
        let Some(doc) = self.docs.get(&(kind, id.to_owned())).and_then(|e| e.doc.clone()) else {
            return (Vec::new(), false);
        };
        let reader = self.reader_of(kind, id);
        self.moments_of(home, now, &doc, id, &reader, days, asker)
    }

    /// As [`Engine::moments`], for a document not stored (a draft), read as
    /// `saver` would read it.
    #[allow(clippy::too_many_arguments)]
    pub fn moments_of(
        &self,
        home: &dyn Home,
        now: i64,
        doc: &Document,
        rule: &str,
        saver: &Reader,
        days: i64,
        asker: &Reader,
    ) -> (Vec<(String, Planned, Option<String>)>, bool) {
        let to = now + days.clamp(1, cal::PREVIEW_DAYS) * DAY;
        self.moments_to(home, now, to, doc, rule, saver, asker)
    }

    /// The first moment a saved rule's calendar triggers have within the
    /// calendar index's horizon (37 days ahead), for a preview whose days
    /// hold none: read as [`Engine::moments`] reads them.
    pub fn next_moment(
        &self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        asker: &Reader,
    ) -> Option<(String, Planned, Option<String>)> {
        let doc = self
            .docs
            .get(&(kind, id.to_owned()))
            .and_then(|e| e.doc.clone())?;
        let reader = self.reader_of(kind, id);
        self.next_moment_of(home, now, &doc, id, &reader, asker)
    }

    /// As [`Engine::next_moment`], for a document not stored (a draft).
    pub fn next_moment_of(
        &self,
        home: &dyn Home,
        now: i64,
        doc: &Document,
        rule: &str,
        saver: &Reader,
        asker: &Reader,
    ) -> Option<(String, Planned, Option<String>)> {
        self.moments_to(home, now, now + cal::HORIZON_AHEAD_MS, doc, rule, saver, asker)
            .0
            .into_iter()
            .next()
    }

    /// The moments from `now` to `to`, at most 200, and whether there were more.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn moments_to(
        &self,
        home: &dyn Home,
        now: i64,
        to: i64,
        doc: &Document,
        rule: &str,
        saver: &Reader,
        asker: &Reader,
    ) -> (Vec<(String, Planned, Option<String>)>, bool) {
        let Document::Rule(r) = doc else {
            return (Vec::new(), false);
        };
        let mut out: Vec<(String, Planned, Option<String>)> = Vec::new();
        for t in &r.when {
            let When::Calendar(c) = &t.what else { continue };
            if !c.timed() {
                continue;
            }
            let mine = self.moments_between(home, saver, rule, c, now, to);
            let theirs: HashMap<(String, String), CalItem> = home
                .calendar_items(
                    asker,
                    &c.calendars.clone().unwrap_or_default(),
                    now - 2 * DAY,
                    to + 31 * DAY,
                )
                .into_iter()
                .map(|i| ((i.calendar.clone(), i.occurrence.clone()), i))
                .collect();
            for (p, item) in mine {
                let title = match &item {
                    Some(i) => {
                        // An item the asker does not see is not shown.
                        let Some(o) = theirs.get(&(i.calendar.clone(), i.occurrence.clone())) else {
                            continue;
                        };
                        let level = i.detail.min(o.detail);
                        i.title.clone().filter(|_| level >= Detail::Titles)
                    }
                    None => None,
                };
                out.push((t.id.clone(), p, title));
            }
        }
        out.sort_by(|a, b| a.1.cmp(&b.1));
        let more = out.len() > cal::PREVIEW_MOMENTS;
        out.truncate(cal::PREVIEW_MOMENTS);
        (out, more)
    }

    /// Try with this event: runs a rule dry as `item`'s `moment` would start
    /// its calendar trigger (`trigger`, else the rule's first calendar
    /// trigger), with the facts that moment gives; the core gives the item
    /// at the lower of the levels of the rule's saver and the asker. Writes
    /// nothing. Gives the run's id.
    pub fn try_with_event(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        trigger: Option<&str>,
        item: CalItem,
        moment: Moment,
    ) -> Result<String, String> {
        let Some(doc) = self
            .docs
            .get(&(DocKind::Rule, rule.to_owned()))
            .and_then(|e| e.doc.clone())
        else {
            return Err(format!("there is no rule {rule}"));
        };
        let Document::Rule(r) = doc.as_ref() else {
            return Err(format!("there is no rule {rule}"));
        };
        let found = r
            .when
            .iter()
            .enumerate()
            .find(|(_, t)| matches!(t.what, When::Calendar(_)) && trigger.is_none_or(|id| t.id == id));
        let Some((i, t)) = found else {
            return Err("the rule has no such calendar trigger".into());
        };
        let reader = self.reader_of(DocKind::Rule, rule);
        let p = Planned {
            at: now,
            occurrence: item.occurrence.clone(),
            calendar: item.calendar.clone(),
            moment,
        };
        let mut facts = self.cal_facts(home, &reader, &t.id, &p, Some(&item), now);
        facts.extra.insert("pretended".into(), json!(true));
        let _ = i;
        let started = self.start_doc_run(
            home,
            now,
            DocKind::Rule,
            rule,
            doc.clone(),
            facts,
            Vec::new(),
            None,
            true,
            BTreeMap::new(),
            None,
            super::Carry::default(),
        );
        self.pump(home, now);
        Ok(match started {
            Start::Started(run) | Start::Queued(run) | Start::Ignored(run) => run,
        })
    }

    // --- rule health

    /// What rule health says of a rule's calendars (rules.md, "Rule
    /// health"): `starts_itself` when it writes into a calendar its own
    /// calendar trigger watches, `calendar_untrusted` for a protected rule's
    /// calendar that is no longer trusted, `account_write_needed` for a
    /// synced calendar it writes into whose account has not given the
    /// permission, `calendar_too_large` for a calendar a limit cut. Each with
    /// the calendar's id and name; `calendar_steps_stopped`, with neither,
    /// alone, when the person who saved it left the home.
    pub fn calendar_health(
        &self,
        home: &dyn Home,
        kind: DocKind,
        id: &str,
    ) -> Vec<(&'static str, String, String)> {
        let mut out: Vec<(&'static str, String, String)> = Vec::new();
        let Some(Document::Rule(r)) = self
            .docs
            .get(&(kind, id.to_owned()))
            .and_then(|e| e.doc.as_deref())
        else {
            return out;
        };
        let reader = self.reader_of(kind, id);
        let mut watched: Vec<String> = Vec::new();
        let mut every = false;
        for t in &r.when {
            if let When::Calendar(c) = &t.what {
                match &c.calendars {
                    Some(l) => watched.extend(l.iter().cloned()),
                    None => every = true,
                }
            }
        }
        let mut written: Vec<String> = Vec::new();
        let mut on_fired = false;
        crate::check::walk_steps(&r.then, &mut |s| {
            if let doc::Do::Command {
                target,
                capability,
                command,
                ..
            } = &s.what
                && capability == crate::check::calendar::CALENDAR
                && crate::check::calendar::WRITES.contains(&command.as_str())
            {
                match target {
                    doc::Target::Part { device, .. } if !written.contains(device) => {
                        written.push(device.clone())
                    }
                    doc::Target::Trigger { .. } => on_fired = true,
                    _ => {}
                }
            }
        });
        // A step on the event that fired writes into the calendars it watches.
        if on_fired {
            let all: Vec<String> = if every {
                home.calendars(&reader).into_iter().map(|c| c.id).collect()
            } else {
                watched.clone()
            };
            for c in all {
                if !written.contains(&c) && doc::is_device(&c) {
                    written.push(c);
                }
            }
        }
        // Its saver left the home: its calendar trigger reads nothing and its
        // calendar steps do not run.
        if let Some(p) = &reader.person
            && home.person(p).is_none()
            && (!watched.is_empty() || every || !written.is_empty() || on_fired)
        {
            out.push(("calendar_steps_stopped", String::new(), String::new()));
            return out;
        }
        // What each calendar is, trusted or not: the rule's saver's view.
        let plain = Reader {
            person: reader.person.clone(),
            trusted_only: false,
        };
        let info = |c: &str| -> Option<CalInfo> { home.calendar_info(&plain, c) };
        for d in &written {
            let name = info(d).map(|c| c.name).unwrap_or_else(|| d.clone());
            if every || watched.contains(d) {
                out.push(("starts_itself", d.clone(), name.clone()));
            }
            if info(d).is_some_and(|c| c.synced && !c.account_writes) {
                out.push(("account_write_needed", d.clone(), name));
            }
        }
        for c in &watched {
            if let Some(i) = info(c) {
                if reader.trusted_only && !i.trusted_enough() {
                    out.push(("calendar_untrusted", c.clone(), i.name.clone()));
                }
                if i.too_large {
                    out.push(("calendar_too_large", c.clone(), i.name));
                }
            }
        }
        out
    }

    /// The triggers a calendar trigger state belongs to, for tests of the
    /// planner: when the rule's next calendar moment is planned.
    pub fn calendar_next(&self, rule: &str) -> Option<i64> {
        let e = self.docs.get(&(DocKind::Rule, rule.to_owned()))?;
        e.trig.iter().filter_map(|s: &TrigState| s.next_at).min()
    }
}

/// Where a step sends its text (see [`Engine::calendar_sink`]).
#[derive(Clone, Copy)]
pub(crate) enum Sink<'a> {
    /// A notification to these people, or a message into a conversation
    /// whose members they are now.
    People(&'a [String]),
    /// A speaker in the home: whoever is in the room hears it.
    Speaker,
    /// Out of the home (a chat, an AI model, a web service), or where the
    /// household sees it (a list, a printer, a helper's text).
    Away,
    /// Events written to these calendars: whoever sees them reads them.
    Calendars(&'a [String]),
}

/// The rule a run's calendar writes count against (at most 20 an hour): the
/// first rule of its chain, the run's root cause. A routine a rule runs, and
/// a rule started by a change another rule's run made, count against that
/// rule; a routine a person runs by hand counts against none.
fn root_rule(kind: DocKind, id: &str, lineage: &[String]) -> Option<String> {
    let prefix = format!("{}/", DocKind::Rule.plural());
    lineage
        .iter()
        .find_map(|l| l.strip_prefix(prefix.as_str()).map(str::to_owned))
        .or_else(|| (kind == DocKind::Rule).then(|| id.to_owned()))
}

/// Keeps one item per event among calendars that hold the same UID: the
/// one in the calendar first in the reader's order.
fn fold_uids(items: &mut Vec<CalItem>, order: &HashMap<String, u32>) {
    let rank = |c: &str| order.get(c).copied().unwrap_or(u32::MAX);
    let mut best: HashMap<String, (u32, String)> = HashMap::new();
    for i in items.iter() {
        let Some(uid) = &i.uid else { continue };
        let key = format!("{uid}\u{1f}{}", i.starts);
        let r = rank(&i.calendar);
        match best.get(&key) {
            Some((b, _)) if *b <= r => {}
            _ => {
                best.insert(key, (r, i.calendar.clone()));
            }
        }
    }
    items.retain(|i| match &i.uid {
        Some(uid) => best
            .get(&format!("{uid}\u{1f}{}", i.starts))
            .is_none_or(|(_, c)| *c == i.calendar),
        None => true,
    });
}
