//! The check of calendars in rules (rules.md, "Calendars in rules"): a
//! `calendar` trigger's fields and limits, the `{calendars}` node and the
//! calendar and day functions, the facts of the event that fired, trusted
//! calendars for a rule with a step on a lock, a door or the alarm panel
//! (`untrusted_calendar`), the steps that would send what a calendar holds
//! to someone who may not see it (`calendar_text`), and the calendar's own
//! commands in steps.

use homesm_base::time::parse_duration;

use super::*;
use crate::calendar::{self as cal, CalInfo, Detail};
use crate::doc::{CalendarTrigger, Moment};

/// The capability of calendars.
pub(crate) const CALENDAR: &str = "calendar";
/// The calendar's commands that write an event.
pub(crate) const WRITES: [&str; 3] = ["add_event", "change_event", "remove_event"];
/// What of an event a calendar write puts where those who see the calendar
/// read it.
pub(crate) const WRITTEN: [&str; 4] = ["title", "place", "notes", "tags"];

/// Whether a command's argument sends text where others see or hear it
/// (rules.md, "Levels"): every argument of type text (a list's item, a
/// printer's page, a speaker's words, a helper's text), all of a message to
/// a chat or a topic, and of a calendar's write the event's title, place,
/// notes and tags as `add_event` and `change_event` write them (a removal's
/// title only finds the event).
pub(crate) fn sends_text(capability: &str, command: &str, arg: &str) -> bool {
    if capability == CALENDAR {
        return matches!(command, "add_event" | "change_event") && WRITTEN.contains(&arg);
    }
    if matches!(capability, "messaging" | "message_topic") {
        return true;
    }
    homesm_base::catalogue::Catalogue::get()
        .capability(capability)
        .and_then(|c| c.command(command))
        .and_then(|c| c.args.iter().find(|a| a.id == arg))
        .is_some_and(|a| a.kind == homesm_base::catalogue::ValueType::Text)
}

impl Ck<'_> {
    /// A calendar the rule names, as its saver sees it; a problem when there
    /// is none (or the saver does not see it: then it does not exist for them).
    fn calendar_named(&mut self, id: &str, at: &str) -> Option<CalInfo> {
        if self.portable {
            return None;
        }
        match self
            .home
            .calendar_info(&self.reader, id)
            .filter(|c| c.level.is_some())
        {
            Some(c) => Some(c),
            None => {
                self.prob(at, ProblemCode::UnknownId, format!("there is no calendar {id}"));
                None
            }
        }
    }

    /// A calendar read through its values or events: one its saver sees
    /// (else as for a calendar that is not there), and in a protected rule
    /// a trusted one.
    pub(super) fn calendar_input(&mut self, device: &str, at: &str) {
        if self.portable {
            return;
        }
        match self.home.calendar_info(&self.reader, device).filter(|c| c.level.is_some()) {
            None => self.prob(at, ProblemCode::UnknownId, format!("there is no calendar {device}")),
            Some(c) if self.protected && !c.trusted_enough() => self.prob(
                at,
                ProblemCode::UntrustedCalendar,
                format!(
                    "{} is not trusted: a rule with a step on a lock, a door or the alarm reads only calendars an administrator marked trusted, and holiday layers",
                    c.name
                ),
            ),
            Some(_) => {}
        }
    }

    /// Calendars a rule names, checked: each one is a calendar its saver
    /// sees, and in a protected rule each one is trusted or a holiday layer.
    /// `None` (every calendar) is refused in a protected rule.
    pub(super) fn calendar_list(&mut self, ids: Option<&[String]>, at: &str) -> Vec<String> {
        let ids = match ids {
            Some(ids) if !ids.is_empty() => ids,
            _ => {
                if self.protected && !self.portable {
                    self.prob(
                        at,
                        ProblemCode::UntrustedCalendar,
                        "a rule with a step on a lock, a door or the alarm names its calendars, each trusted: every calendar it may read can grow",
                    );
                }
                return self.every_calendar();
            }
        };
        let mut out = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let p = idx(at, i);
            let Some(c) = self.calendar_named(id, &p) else {
                continue;
            };
            if self.protected && !c.trusted_enough() {
                self.prob(
                    &p,
                    ProblemCode::UntrustedCalendar,
                    format!(
                        "{} is not trusted: a rule with a step on a lock, a door or the alarm reads only calendars an administrator marked trusted, and holiday layers",
                        c.name
                    ),
                );
            }
            out.push(c.id);
        }
        out
    }

    /// Every calendar the saver may read, the home's holiday layers
    /// included, in their order.
    fn every_calendar(&self) -> Vec<String> {
        if self.portable {
            return Vec::new();
        }
        self.home
            .calendars(&self.reader)
            .into_iter()
            .map(|c| c.id)
            .collect()
    }

    /// A `calendar` trigger.
    pub(super) fn calendar_trigger(&mut self, t: &CalendarTrigger, at: &str, info: &mut TrigInfo) {
        let names = self.calendar_list(t.calendars.as_deref(), &ptr(at, "calendars"));
        info.calendars = Some(names.clone());
        let ev = t.of_event();
        info.calendar = ev;
        info.item = ev;
        info.event = true;
        info.device = ev;
        if ev {
            match names.as_slice() {
                [one] if doc::is_device(one) => info.part = Some((one.clone(), "main".into())),
                _ => info.some_part = true,
            }
        }
        let has = |k: bool, key: &str, ck: &mut Self, ok: bool, why: &str| {
            if k && !ok {
                ck.prob(ptr(at, key), ProblemCode::Shape, why.to_owned());
            }
        };
        let m = t.moment;
        let starts_ends = matches!(m, Moment::Starts | Moment::Ends);
        has(
            t.offset.is_some(),
            "offset",
            self,
            starts_ends,
            "an offset is for starts and ends",
        );
        has(
            t.of.is_some(),
            "of",
            self,
            m == Moment::Day,
            "of is for a day moment",
        );
        has(
            t.day.is_some(),
            "day",
            self,
            m == Moment::Day,
            "day is for a day moment",
        );
        has(
            t.at.is_some(),
            "at",
            self,
            m == Moment::Day,
            "at is for a day moment",
        );
        has(
            t.fields.is_some(),
            "fields",
            self,
            m == Moment::Changed,
            "fields are for changed",
        );
        let people_moment = matches!(m, Moment::Busy | Moment::Free | Moment::DayType);
        has(
            t.person.is_some(),
            "person",
            self,
            people_moment,
            "person is for busy, free and day_type",
        );
        has(
            t.gap.is_some(),
            "gap",
            self,
            matches!(m, Moment::Busy | Moment::Free),
            "gap is for busy and free",
        );
        has(
            t.to.is_some(),
            "to",
            self,
            m == Moment::DayType,
            "to is for day_type",
        );
        if people_moment {
            for (key, given) in [
                ("events", t.events.is_some()),
                ("people", t.people.is_some()),
                ("tags", t.tags.is_some()),
                ("place", t.place.is_some()),
                ("all_day", t.all_day.is_some()),
                ("busy", t.busy.is_some()),
                ("status", t.status.is_some()),
                ("words", t.words.is_some()),
                ("skip", t.skip.is_some()),
            ] {
                has(
                    given,
                    key,
                    self,
                    false,
                    "busy, free and day_type follow a person or the home, not the events one by one",
                );
            }
        }
        if m == Moment::Day && t.at.is_none() {
            self.prob(
                at,
                ProblemCode::MissingArgument,
                "a day moment needs at: its time of day",
            );
        }
        if matches!(m, Moment::Busy | Moment::Free) && t.person.is_none() {
            self.prob(
                at,
                ProblemCode::MissingArgument,
                "busy and free need the person whose time it is",
            );
        }
        if m == Moment::DayType && t.calendars.is_some() {
            self.prob(
                ptr(at, "calendars"),
                ProblemCode::Shape,
                "the day's type comes from the home's holidays and the person's calendars marked days off or vacation",
            );
        }
        if let Some(o) = t.offset.as_deref().and_then(doc::offset_ms)
            && !(-cal::MAX_OFFSET_BEFORE_MS..=cal::MAX_OFFSET_AFTER_MS).contains(&o)
        {
            self.prob(
                ptr(at, "offset"),
                ProblemCode::OutOfRange,
                "an offset is from 30 days before to 24 hours after: the index covers no more",
            );
        }
        if let Some(d) = t.day
            && !(cal::MIN_DAY..=cal::MAX_DAY).contains(&d)
        {
            self.prob(
                ptr(at, "day"),
                ProblemCode::OutOfRange,
                "a day is from 30 days before to 1 day after",
            );
        }
        if let Some(g) = t.gap.as_deref().and_then(parse_duration)
            && g > cal::MAX_GAP_MS
        {
            self.prob(
                ptr(at, "gap"),
                ProblemCode::OutOfRange,
                "a gap is at most 2 hours",
            );
        }
        if let Some(w) = t
            .catch_up
            .as_ref()
            .and_then(|c| c.within.as_deref())
            .and_then(parse_duration)
            && w > cal::MAX_CATCH_UP_MS
        {
            self.prob(
                ptr(&ptr(at, "catch_up"), "within"),
                ProblemCode::OutOfRange,
                "a catch-up is at most 120 minutes",
            );
        }
        if let Some(p) = &t.person {
            self.person(p, &ptr(at, "person"));
        }
        for (key, n, max) in [
            ("events", t.events.as_ref().map_or(0, Vec::len), cal::MAX_EVENTS),
            ("people", t.people.as_ref().map_or(0, Vec::len), cal::MAX_PEOPLE),
            ("tags", t.tags.as_ref().map_or(0, Vec::len), cal::MAX_TAGS),
            (
                "words",
                t.words.as_ref().map_or(0, |w| w.words.len()),
                cal::MAX_WORDS,
            ),
        ] {
            if n > max {
                let p = if key == "words" {
                    ptr(&ptr(at, "words"), "words")
                } else {
                    ptr(at, key)
                };
                self.prob(p, ProblemCode::Limit, format!("{key}: at most {max}"));
            }
        }
        for (i, p) in t.people.iter().flatten().enumerate() {
            self.person(p, &idx(&ptr(at, "people"), i));
        }
        for (i, u) in t.events.iter().flatten().enumerate() {
            if !(1..=cal::MAX_UID).contains(&u.chars().count()) {
                self.prob(
                    idx(&ptr(at, "events"), i),
                    ProblemCode::Limit,
                    format!("an event's UID of 1 to {} characters", cal::MAX_UID),
                );
            }
        }
    }

    /// The facts of the calendar event that started the run.
    pub(super) fn calendar_fact(&mut self, f: Fact, at: &str) -> Ty {
        if !self.triggers.iter().any(|t| t.calendar) {
            self.prob(
                at,
                ProblemCode::UnknownId,
                "no trigger of this rule is a calendar event",
            );
        }
        match f {
            Fact::EventStarts | Fact::EventEnds => Ty::Instant,
            Fact::EventAllDay | Fact::EventBusy => Ty::Bool,
            Fact::EventPeople => Ty::List(Box::new(Ty::Person)),
            Fact::EventTags | Fact::EventLists => Ty::List(Box::new(Ty::Text)),
            Fact::EventKind => Ty::Opt(Some(vec!["event".into(), "holiday".into()])),
            _ => Ty::Text,
        }
    }

    /// A `{calendars}` node, standing as the first argument of a calendar
    /// function.
    pub(super) fn calendars_node(&mut self, ids: &[String], at: &str) -> Ty {
        let p = ptr(at, "calendars");
        let named = if ids.is_empty() { None } else { Some(ids) };
        self.calendar_list(named, &p);
        Ty::List(Box::new(Ty::Text))
    }

    /// The type of a calendar or day function, and its arguments' problems.
    pub(super) fn calendar_func(&mut self, func: Func, args: &[Expr], tys: &[Ty], at: &str) -> Ty {
        let pa = ptr(at, "args");
        let n = tys.len();
        let name = format!("{func:?}");
        let first_is_calendars = |ck: &mut Self| {
            if !matches!(args.first(), Some(Expr::Calendars { .. })) {
                ck.prob(
                    idx(&pa, 0),
                    ProblemCode::WrongType,
                    "the first argument names the calendars: a calendars node",
                );
            }
        };
        let types = || {
            Ty::Opt(Some(
                cal::DayType::ALL.iter().map(|d| d.as_str().to_owned()).collect(),
            ))
        };
        match func {
            Func::CalendarHas => {
                if self.arity(n, 3, 4, at, &name) {
                    first_is_calendars(self);
                    self.expect(&tys[1], &Ty::Instant, &idx(&pa, 1));
                    self.expect(&tys[2], &Ty::Instant, &idx(&pa, 2));
                    if let Some(w) = tys.get(3)
                        && !matches!(w, Ty::Text | Ty::Any)
                    {
                        self.expect(w, &Ty::List(Box::new(Ty::Text)), &idx(&pa, 3));
                    }
                }
                Ty::Bool
            }
            Func::NextEvent => {
                if self.arity(n, 1, 1, at, &name) {
                    first_is_calendars(self);
                }
                Ty::Instant
            }
            Func::Events => {
                if self.arity(n, 3, 3, at, &name) {
                    first_is_calendars(self);
                    self.expect(&tys[1], &Ty::Instant, &idx(&pa, 1));
                    self.expect(&tys[2], &Ty::Instant, &idx(&pa, 2));
                }
                Ty::Text
            }
            Func::Busy => {
                if self.arity(n, 1, 1, at, &name) {
                    self.expect(&tys[0], &Ty::Person, &idx(&pa, 0));
                }
                Ty::Bool
            }
            Func::FreeBetween => {
                if self.arity(n, 3, 3, at, &name) {
                    self.expect(&tys[0], &Ty::Person, &idx(&pa, 0));
                    self.expect(&tys[1], &Ty::Instant, &idx(&pa, 1));
                    self.expect(&tys[2], &Ty::Instant, &idx(&pa, 2));
                }
                Ty::Bool
            }
            Func::DayType | Func::IsWorkday | Func::SchoolDay => {
                if self.arity(n, 1, 2, at, &name) {
                    self.expect(&tys[0], &Ty::Instant, &idx(&pa, 0));
                    if let Some(t) = tys.get(1) {
                        self.expect(t, &Ty::Person, &idx(&pa, 1));
                    }
                }
                if func == Func::DayType { types() } else { Ty::Bool }
            }
            Func::PublicHoliday => {
                if self.arity(n, 1, 1, at, &name) {
                    self.expect(&tys[0], &Ty::Instant, &idx(&pa, 0));
                }
                Ty::Bool
            }
            Func::DayIs => {
                if self.arity(n, 1, 3, at, &name) {
                    self.expect(&tys[0], &types(), &idx(&pa, 0));
                    self.opt_literal(&args[0], &idx(&pa, 0), &types());
                    match (tys.get(1), tys.get(2)) {
                        (Some(Ty::Person), None) | (None, None) => {}
                        (Some(t), p) => {
                            self.expect(t, &Ty::Instant, &idx(&pa, 1));
                            if let Some(p) = p {
                                self.expect(p, &Ty::Person, &idx(&pa, 2));
                            }
                        }
                        (None, Some(_)) => {}
                    }
                }
                Ty::Bool
            }
            _ => Ty::Any,
        }
    }

    /// A step that sends text where others see or hear it (`sink`): refused
    /// when its texts read a calendar that someone it reaches may not see
    /// at the level the text needs (`titles` for the trigger's event's
    /// text, `events()` and the words of `calendar_has()`; `busy` for
    /// `next_event()` and whether `calendar_has()` finds one), capped at
    /// the saver's own level: someone else's personal calendar's text where
    /// others see or hear it, and a home calendar a person named in a
    /// notification, or the household as a whole for a speaker, a group
    /// of recipients, a chat, a conversation of the home's chat, a model or
    /// a web service, sees below that. The run checks again against the
    /// recipients it then has (a conversation's members then).
    pub(super) fn calendar_sink(&mut self, parts: &[&TextPart], sink: SaveSink, at: &str) {
        if self.portable
            || matches!(sink, SaveSink::People(p) if p.iter().all(|x| Some(x) == self.reader.person.as_ref()))
        {
            return;
        }
        if self.list_sink(parts, sink, at) {
            return;
        }
        let calendar_trigger = self.triggers.iter().any(|t| t.calendar);
        // `None`: the trigger's calendars; an empty list: every calendar.
        let mut sources: Vec<(Option<Vec<String>>, Detail)> = Vec::new();
        for tp in parts {
            let TextPart::Expr { expr } = tp else { continue };
            if crate::eval::calendar_text(expr, calendar_trigger).is_some() && expr_reads_trigger(expr) {
                sources.push((None, Detail::Titles));
            }
            expr.visit(&mut |n| {
                let Expr::Fn { func, args: Some(a) } = n else {
                    return;
                };
                let need = match func {
                    // Which lists the trigger's event links follows its
                    // title.
                    Func::ListItems if a.first().is_some_and(expr_reads_trigger) => {
                        sources.push((None, Detail::Titles));
                        return;
                    }
                    Func::Events => Detail::Titles,
                    Func::CalendarHas if a.len() > 3 => Detail::Titles,
                    Func::CalendarHas | Func::NextEvent => Detail::Busy,
                    _ => return,
                };
                if let Some(Expr::Calendars { calendars }) = a.first() {
                    sources.push((Some(calendars.clone()), need));
                }
            });
        }
        let mut ids: Vec<(String, Detail)> = Vec::new();
        for (s, need) in sources {
            let list = match s {
                None => self
                    .triggers
                    .iter()
                    .filter(|t| t.calendar)
                    .flat_map(|t| t.calendars.clone().unwrap_or_default())
                    .collect(),
                Some(l) if l.is_empty() => self.every_calendar(),
                Some(l) => l,
            };
            ids.extend(list.into_iter().map(|id| (id, need)));
        }
        ids.sort();
        ids.dedup();
        let saver = self.reader.person.clone();
        let level_of = |r: &Reader, id: &str| self.home.calendar_info(r, id).and_then(|c| c.level);
        for (id, need) in ids {
            let Some(c) = self.home.calendar_info(&self.reader, &id) else {
                continue;
            };
            if c.layer {
                continue;
            }
            // What the saver sees is the most the text can carry.
            let Some(need) = c.level.map(|l| l.min(need)) else {
                continue;
            };
            let someone_else = c.owner.is_some() && c.owner != saver;
            // Into the calendar it came from, it goes nowhere new.
            if matches!(sink, SaveSink::Calendars(t) if t.iter().all(|x| *x == id)) {
                continue;
            }
            if someone_else && need >= Detail::Titles {
                self.prob(
                    at,
                    ProblemCode::CalendarText,
                    format!(
                        "this would send the text of {}, someone else's calendar, where others see or hear it",
                        c.name
                    ),
                );
                return;
            }
            if c.owner.is_some() {
                continue;
            }
            let below = |l: Option<Detail>| l.is_none_or(|l| l < need);
            let who = match sink {
                SaveSink::People(people) => people
                    .iter()
                    .filter(|p| Some(*p) != saver.as_ref())
                    .find(|p| below(level_of(&Reader::person((*p).clone()), &id)))
                    .cloned(),
                SaveSink::Everyone => {
                    below(level_of(&Reader::default(), &id)).then(|| "the household".to_owned())
                }
                // Whoever sees a calendar it writes to at that level sees
                // this one so too.
                SaveSink::Calendars(targets) => {
                    let readers = std::iter::once(Reader::default())
                        .chain(self.home.person_ids().into_iter().map(Reader::person));
                    let mut who = None;
                    for r in readers {
                        let reads_target = targets
                            .iter()
                            .filter(|t| **t != id)
                            .any(|t| !below(level_of(&r, t)));
                        if reads_target && below(level_of(&r, &id)) {
                            who = Some(r.person.clone().unwrap_or_else(|| "the household".to_owned()));
                            break;
                        }
                    }
                    who
                }
            };
            if let Some(who) = who {
                self.prob(
                    at,
                    ProblemCode::CalendarText,
                    format!("this would send what {} holds where {who} may not see it", c.name),
                );
                return;
            }
        }
    }

    /// A step whose texts read the items of lists named in it
    /// (`list_items([Shopping])`): refused when a person it names, or for a
    /// speaker, a group of recipients, a calendar, a chat, a model or a web
    /// service anyone who lives in the home, may not see one of them. The
    /// lists of the trigger's event are checked at each run. Whether it
    /// was refused.
    fn list_sink(&mut self, parts: &[&TextPart], sink: SaveSink, at: &str) -> bool {
        let mut lists: Vec<String> = Vec::new();
        for tp in parts {
            let TextPart::Expr { expr } = tp else { continue };
            expr.visit(&mut |n| {
                let Expr::Fn {
                    func: Func::ListItems,
                    args: Some(a),
                } = n
                else {
                    return;
                };
                match a.first() {
                    Some(Expr::Text { text }) => lists.push(text.clone()),
                    Some(Expr::List { list }) => lists.extend(list.iter().filter_map(|x| match x {
                        Expr::Text { text } => Some(text.clone()),
                        _ => None,
                    })),
                    _ => {}
                }
            });
        }
        lists.sort();
        lists.dedup();
        let saver = self.reader.person.clone();
        for list in lists {
            let who = match sink {
                SaveSink::People(people) => people
                    .iter()
                    .filter(|p| Some(*p) != saver.as_ref())
                    .find(|p| self.home.list_seen(Some(p.as_str()), &list) == Some(false))
                    .cloned(),
                SaveSink::Everyone | SaveSink::Calendars(_) => (self.home.list_seen(None, &list)
                    == Some(false))
                .then(|| "everyone in the home".to_owned()),
            };
            if let Some(who) = who {
                let name = self.home.device(&list).map_or(list, |d| d.name);
                self.prob(
                    at,
                    ProblemCode::ListText,
                    format!("this would send what {name} holds where {who} may not see it"),
                );
                return true;
            }
        }
        false
    }

    /// A step's command to a calendar: `copy_of` is the core's own; a step
    /// on the part that fired changes or removes only where every calendar
    /// the trigger can name has the feature; the saver may write there.
    pub(super) fn calendar_command(
        &mut self,
        target: &Target,
        command: &str,
        args: Option<&std::collections::BTreeMap<String, Expr>>,
        parts: &[(String, String)],
        at: &str,
    ) {
        if !WRITES.contains(&command) {
            return;
        }
        if args.is_some_and(|a| a.contains_key("copy_of")) {
            self.prob(
                ptr(&ptr(at, "args"), "copy_of"),
                ProblemCode::Shape,
                "copy_of is the core's own: a step never sets it",
            );
        }
        if self.portable {
            return;
        }
        let feature = if command == "change_event" {
            "change"
        } else {
            "write"
        };
        let mut named: Vec<String> = parts.iter().map(|(d, _)| d.clone()).collect();
        if matches!(target, Target::Trigger { .. }) {
            for t in self.triggers.iter().filter(|t| t.calendar) {
                named.extend(t.calendars.clone().unwrap_or_default());
            }
        }
        named.sort();
        named.dedup();
        for id in named {
            if id.starts_with("holidays:") {
                self.prob(
                    ptr(at, "target"),
                    ProblemCode::UnknownCommand,
                    "a holiday layer takes no events",
                );
                continue;
            }
            let Some(c) = self.home.calendar_info(&self.reader, &id) else {
                continue;
            };
            if matches!(target, Target::Trigger { .. }) && !c.features.iter().any(|f| f == feature) {
                self.prob(
                    ptr(at, "command"),
                    ProblemCode::UnknownCommand,
                    format!(
                        "{} cannot {command}: it does not have the feature {feature}",
                        c.name
                    ),
                );
            }
            if !c.writable {
                self.prob(
                    ptr(at, "target"),
                    ProblemCode::UnknownCommand,
                    format!(
                        "whoever saves this rule may not change the events of {}, so the rule may not either",
                        c.name
                    ),
                );
            }
        }
    }
}

/// Where a step's text goes, as the check knows it when the rule is saved.
#[derive(Clone, Copy)]
pub(super) enum SaveSink<'a> {
    /// A notification to these people.
    People(&'a [String]),
    /// Anyone in the home or out of it: a group of recipients, a speaker, a
    /// chat, a conversation of the home's chat (whose members may change),
    /// an AI model, a web service, a list, a printer.
    Everyone,
    /// Events written to these calendars: whoever sees them.
    Calendars(&'a [String]),
}

/// Whether an expression reads the text of the event that started the run.
fn expr_reads_trigger(e: &Expr) -> bool {
    let mut found = false;
    e.visit(&mut |n| {
        if let Expr::Trigger { .. } = n {
            found = true;
        }
    });
    found
}
