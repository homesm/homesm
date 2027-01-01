//! What to-do lists and lists of chores add to an item (architecture.md,
//! A55; docs/contracts/api.md, "Lists kept in HomeSM"): who it is for
//! (anyone, one person, or each of several, who tick their own share in one
//! item), how it repeats in place (an iCalendar RRULE that `homesm_ical`
//! reads, from its due date, or a time after it was done), Important, an
//! icon or an emoji and a part of the day, and a note, which is on disk
//! only (`list_item.more`'s `note`, read when asked for). Also the
//! reminders sent when an item falls due, and Today and Mine across a
//! person's lists (`GET /lists/today`, the topic `lists`).

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value as Json, json};

use super::words::{language_of, words};
use super::{Act, By, Due, Item, MODULE, More};
use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// People an item is for, at most.
pub const MAX_FOR: usize = 10;
/// Characters in an item's note.
pub const MAX_NOTE: usize = 500;
/// Characters in a repeat rule.
pub const MAX_RULE: usize = 256;
/// Characters in an item's icon: one emoji may take several.
pub const MAX_ICON: usize = 16;
/// Items in a person's Today and Mine together, at most: the soonest due first.
pub const MAX_TODAY: usize = 200;
/// The hour of its day an item due on a date is reminded at, in the home's
/// time zone.
pub const REMIND_HOUR: u32 = 9;
/// Item texts one reminder names; more are counted.
const REMIND_TEXTS: usize = 3;

/// The part of the day a chore belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Morning,
    Afternoon,
    Evening,
}

impl Part {
    pub fn as_str(self) -> &'static str {
        match self {
            Part::Morning => "morning",
            Part::Afternoon => "afternoon",
            Part::Evening => "evening",
        }
    }

    pub fn parse(s: &str) -> Option<Part> {
        [Part::Morning, Part::Afternoon, Part::Evening]
            .into_iter()
            .find(|p| p.as_str() == s)
    }
}

/// How an item repeats in place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Repeat {
    /// An iCalendar RRULE: by the calendar from the item's due date, or,
    /// `after_done`, `FREQ` and `INTERVAL` only: that long after it was done.
    pub rule: Box<str>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub after_done: bool,
}

/// A share of an item for several people, ticked off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    /// The person's id.
    #[serde(rename = "p")]
    pub person: Box<str>,
    pub at: i64,
}

/// An item's to-do fields, each optional, in `list_item.more` as `todo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    /// Shown first.
    #[serde(default, skip_serializing_if = "is_false")]
    pub important: bool,
    /// The people it is for: none, anyone (the first tick counts); one; or
    /// several, each ticking their own share.
    #[serde(default, rename = "for", skip_serializing_if = "<[_]>::is_empty")]
    pub people: Box<[Box<str>]>,
    /// The shares ticked off, of an item for several people.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub shares: Box<[Share]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
    /// An emoji or a short sign of one's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Whether `list_item.more` has a note: the note itself stays on disk.
pub fn noted<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Option::<serde::de::IgnoredAny>::deserialize(d)?.is_some())
}

pub fn todo_of(it: &Item) -> Option<&Todo> {
    it.more.todo.as_deref()
}

/// For several people: each ticks their own share.
fn each(t: &Todo) -> bool {
    t.people.len() >= 2
}

/// Drops the to-do fields when none is set, so the item holds nothing.
fn tidy(more: &mut More) {
    if more.todo.as_deref().is_some_and(|t| *t == Todo::default()) {
        more.todo = None;
    }
}

/// An item's to-do fields as the API answers them, added to its JSON.
pub fn json_into(more: &More, v: &mut Json) {
    if more.noted {
        v["has_note"] = json!(true);
    }
    let Some(t) = more.todo.as_deref() else {
        return;
    };
    if t.important {
        v["important"] = json!(true);
    }
    if !t.people.is_empty() {
        v["for"] = json!(t.people);
    }
    if !t.shares.is_empty() {
        v["shares"] = Json::Array(
            t.shares
                .iter()
                .map(|s| json!({ "person": s.person, "at": format_rfc3339(s.at) }))
                .collect(),
        );
    }
    if let Some(r) = &t.repeat {
        v["repeat"] = json!({ "rule": r.rule, "after_done": r.after_done });
    }
    if let Some(i) = &t.icon {
        v["icon"] = json!(i);
    }
    if let Some(p) = t.part {
        v["part"] = json!(p.as_str());
    }
}

/// A list's item document with the people it names under new ids (a
/// home brought in from a package).
pub fn moved(more: &Json, id: impl Fn(&str) -> String) -> Json {
    let mut m = more.clone();
    if let Some(t) = m.get_mut("todo") {
        if let Some(list) = t.get_mut("for").and_then(Json::as_array_mut) {
            for p in list.iter_mut() {
                if let Some(s) = p.as_str() {
                    *p = json!(id(s));
                }
            }
        }
        if let Some(list) = t.get_mut("shares").and_then(Json::as_array_mut) {
            for s in list.iter_mut() {
                if let Some(p) = s.get("p").and_then(Json::as_str).map(&id) {
                    s["p"] = json!(p);
                }
            }
        }
    }
    m
}

// ------------------------------------------------------------------ changes

/// The fields as a new item or a change brings them, not yet checked.
#[derive(Debug, Default, Clone, Copy)]
pub struct Raw<'a> {
    pub important: Option<bool>,
    pub people: Option<&'a Json>,
    pub repeat: Option<&'a Json>,
    pub icon: Option<&'a Json>,
    pub part: Option<&'a Json>,
    pub note: Option<&'a Json>,
    pub who: Option<&'a str>,
}

/// What a new item or a change sets of these fields, checked; each field
/// given replaces the item's (`Some(None)` removes it).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Change {
    pub important: Option<bool>,
    pub people: Option<Box<[Box<str>]>>,
    pub repeat: Option<Option<Repeat>>,
    pub icon: Option<Option<Box<str>>>,
    pub part: Option<Option<Part>>,
    pub note: Option<Option<String>>,
    /// Whose tick it is: a share's, or the person a wall panel was told did it.
    pub who: Option<Box<str>>,
}

impl Change {
    /// Whether it sets a field of an item (whose tick it is, aside).
    pub fn sets(&self) -> bool {
        *self
            != Change {
                who: self.who.clone(),
                ..Change::default()
            }
    }
}

/// Whether a person is one of a home's.
fn of_home(m: &Model, home: &str, person: &str) -> bool {
    m.people.contains_key(person) && (!m.building.on || m.building.membership(home, person).is_some())
}

fn null_or<'a, T>(
    v: Option<&'a Json>,
    f: impl FnOnce(&'a Json) -> Result<Option<T>, ApiError>,
) -> Result<Option<Option<T>>, ApiError> {
    match v {
        None => Ok(None),
        Some(Json::Null) => Ok(Some(None)),
        Some(x) => f(x).map(Some),
    }
}

/// A repeat rule an item may have: one `homesm_ical` reads, ended by
/// `UNTIL`, never by `COUNT` (an item repeats from its own last time); after
/// it was done, `FREQ` and `INTERVAL` only.
pub fn check_rule(rule: &str, after_done: bool) -> Result<(), ApiError> {
    let bad = |why: &str| Err(ApiError::invalid("/repeat/rule", why));
    if rule.is_empty() || rule.len() > MAX_RULE || !homesm_ical::ical::rule_ok(rule) {
        return bad(
            "an iCalendar RRULE of at most 256 characters: FREQ daily, weekly, monthly or yearly, with INTERVAL, UNTIL, BYDAY, BYMONTHDAY, BYMONTH, BYSETPOS",
        );
    }
    let keys: Vec<String> = rule
        .split(';')
        .filter_map(|p| p.split_once('='))
        .map(|(k, _)| k.trim().to_ascii_uppercase())
        .collect();
    if keys.iter().any(|k| k == "COUNT") {
        return bad("an item repeats until UNTIL or until its repeat is removed, not COUNT times");
    }
    if after_done && keys.iter().any(|k| k != "FREQ" && k != "INTERVAL") {
        return bad("a repeat after it was done has FREQ and INTERVAL only");
    }
    Ok(())
}

/// A note as it is kept: line breaks as `\n`, other control characters as
/// spaces, trimmed; empty is none.
fn clean_note(s: &str) -> Result<Option<String>, ApiError> {
    let n: String = s
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    let n = n.trim();
    if n.chars().count() > MAX_NOTE {
        return Err(ApiError::invalid("/note", "a note of at most 500 characters"));
    }
    Ok((!n.is_empty()).then(|| n.to_owned()))
}

impl Change {
    /// Checks the fields for a list of a home.
    pub fn read(m: &Model, home: &str, raw: Raw) -> Result<Change, ApiError> {
        let people = match raw.people {
            None => None,
            // Null, as an empty list: anyone.
            Some(Json::Null) => Some(Box::default()),
            Some(Json::Array(list)) => {
                if list.len() > MAX_FOR {
                    return Err(ApiError::invalid("/for", "at most 10 people"));
                }
                let mut out: Vec<Box<str>> = Vec::new();
                for (i, p) in list.iter().enumerate() {
                    let Some(p) = p.as_str().filter(|p| of_home(m, home, p)) else {
                        return Err(ApiError::invalid(format!("/for/{i}"), "a person of this home"));
                    };
                    if !out.iter().any(|x| **x == *p) {
                        out.push(p.into());
                    }
                }
                Some(out.into_boxed_slice())
            }
            Some(_) => return Err(ApiError::invalid("/for", "people of this home, or null")),
        };
        let who = match raw.who {
            Some(w) if !of_home(m, home, w) => {
                return Err(ApiError::invalid("/who", "a person of this home"));
            }
            w => w.map(Into::into),
        };
        let repeat = null_or(raw.repeat, |x| {
            let rule = x.get("rule").and_then(Json::as_str).map(str::trim);
            let after_done = match x.get("after_done") {
                None => false,
                Some(Json::Bool(b)) => *b,
                Some(_) => return Err(ApiError::invalid("/repeat/after_done", "true or false")),
            };
            let Some(rule) = rule.filter(|_| {
                x.as_object()
                    .is_some_and(|o| o.keys().all(|k| k == "rule" || k == "after_done"))
            }) else {
                return Err(ApiError::invalid("/repeat", "{rule, after_done} or null"));
            };
            check_rule(rule, after_done)?;
            Ok(Some(Repeat {
                rule: rule.into(),
                after_done,
            }))
        })?;
        let icon = null_or(raw.icon, |x| {
            let s = x
                .as_str()
                .map(str::trim)
                .ok_or_else(|| ApiError::invalid("/icon", "a text or null"))?;
            if s.chars().count() > MAX_ICON || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(ApiError::invalid(
                    "/icon",
                    "an emoji or a sign of at most 16 characters",
                ));
            }
            Ok((!s.is_empty()).then(|| s.into()))
        })?;
        let part = null_or(raw.part, |x| {
            x.as_str()
                .and_then(Part::parse)
                .map(Some)
                .ok_or_else(|| ApiError::invalid("/part", "morning, afternoon, evening or null"))
        })?;
        let note = null_or(raw.note, |x| {
            x.as_str()
                .ok_or_else(|| ApiError::invalid("/note", "a text or null"))
                .and_then(clean_note)
        })?;
        Ok(Change {
            important: raw.important,
            people,
            repeat,
            icon,
            part,
            note,
            who,
        })
    }
}

/// Puts a change's fields on an item (the note aside, which is written on
/// its own); answers whether they changed. Changing who it is for starts
/// the shares again. A repeat by the calendar needs a due date: the caller
/// puts the item back when this fails.
pub fn apply(it: &mut Item, c: &Change) -> Result<bool, ApiError> {
    let before = it.more.todo.clone();
    {
        let t = it.more.todo.get_or_insert_with(Box::default);
        if let Some(x) = c.important {
            t.important = x;
        }
        if let Some(p) = &c.people
            && *p != t.people
        {
            t.people = p.clone();
            t.shares = Box::default();
        }
        if let Some(r) = &c.repeat {
            t.repeat = r.clone();
        }
        if let Some(i) = &c.icon {
            t.icon = i.clone();
        }
        if let Some(p) = c.part {
            t.part = p;
        }
    }
    tidy(&mut it.more);
    if it.due.is_none()
        && todo_of(it)
            .and_then(|t| t.repeat.as_ref())
            .is_some_and(|r| !r.after_done)
    {
        return Err(ApiError::invalid(
            "/repeat",
            "a repeat by the calendar needs a due date",
        ));
    }
    Ok(it.more.todo != before)
}

/// The person a tick is for: the one given, else the person who ticked.
fn tick_person<'a>(who: Option<&'a str>, act: &'a Act) -> Option<&'a str> {
    who.or_else(|| act.by.as_deref().and_then(|b| b.strip_prefix("person:")))
}

/// The next due date or time of an item that repeats, ticked off at `at`:
/// by the calendar, the first day of its rule after both its due date and
/// that day; after it was done, that long after that day. A time of day
/// stays. `None` when the repeat has ended.
pub fn next_due(rep: &Repeat, due: Option<Due>, at: i64, tz: &TimeZone) -> Option<Due> {
    let today = tz.local_day(at);
    let (day, secs) = match due {
        Some(Due::Date(d)) => (Some(d), None),
        Some(Due::At(t)) => (Some(tz.local_day(t)), Some(tz.civil(t).seconds_of_day())),
        None => (None, None),
    };
    let next = if rep.after_done {
        homesm_ical::ical::next_day(&rep.rule, today, today)?
    } else {
        let start = day?;
        homesm_ical::ical::next_day(&rep.rule, start, start.max(today))?
    };
    Some(match secs {
        Some(s) => Due::At(tz.at_day_time(next, s)),
        None => Due::Date(next),
    })
}

/// Ticks an item off, done by `who` (a person) or else by whoever ticked
/// it: one for several people takes that person's share, and is done when
/// every share is; one that repeats records who and when and moves on to
/// its next due date (done only once its repeat has ended). A tick sent
/// late for a time a repeating item has already been ticked off since is
/// passed over. Without `shares` (a shopping list, where an item is bought
/// once), an item for several people is ticked off as one for anyone.
/// Answers whether something was ticked off.
pub fn tick(
    it: &mut Item,
    who: Option<&str>,
    act: &Act,
    tz: &TimeZone,
    shares: bool,
) -> Result<bool, ApiError> {
    if it.done {
        return Ok(false);
    }
    let mut by: Option<By> = who.map(super::by_person).or_else(|| act.by.clone());
    let (repeat, several) = match todo_of(it) {
        Some(t) => (t.repeat.clone(), shares && each(t)),
        None => (None, false),
    };
    if repeat.is_some() && it.done_at.is_some_and(|t| t > act.at) {
        return Ok(false);
    }
    if several {
        let Some(person) = tick_person(who, act) else {
            return Err(ApiError::invalid(
                "/who",
                "who did it: one of the people it is for",
            ));
        };
        let Some(t) = it.more.todo.as_deref_mut() else {
            return Ok(false);
        };
        if !t.people.iter().any(|p| **p == *person) {
            return Err(ApiError::invalid("/who", "one of the people it is for"));
        }
        if t.shares.iter().any(|s| *s.person == *person) {
            return Ok(false);
        }
        let mut shares = t.shares.to_vec();
        shares.push(Share {
            person: person.into(),
            at: act.at,
        });
        t.shares = shares.into_boxed_slice();
        if t.people.iter().any(|p| !t.shares.iter().any(|s| s.person == *p)) {
            return Ok(true);
        }
        by = Some(super::by_person(person));
    }
    if let Some(rep) = &repeat
        && let Some(next) = next_due(rep, it.due, act.at, tz)
    {
        it.due = Some(next);
        it.done_at = Some(act.at);
        it.done_by = by;
        if let Some(t) = it.more.todo.as_deref_mut() {
            t.shares = Box::default();
        }
        return Ok(true);
    }
    it.done = true;
    it.done_at = Some(act.at);
    it.done_by = by;
    Ok(true)
}

/// Puts an item back to do: for several people, the share of `who` (or of
/// the person asking) when they had ticked it; else the whole item, unless
/// it was ticked off after the change was made. Answers whether it changed.
pub fn untick(it: &mut Item, who: Option<&str>, act: &Act, shares: bool) -> bool {
    let person = tick_person(who, act).map(str::to_owned);
    if let (Some(t), Some(p)) = (it.more.todo.as_deref_mut(), person.as_deref())
        && shares
        && each(t)
        && let Some(i) = t.shares.iter().position(|s| *s.person == *p && s.at <= act.at)
    {
        let mut shares = t.shares.to_vec();
        shares.remove(i);
        t.shares = shares.into_boxed_slice();
        it.done = false;
        it.done_at = None;
        it.done_by = None;
        return true;
    }
    if it.done && it.done_at.is_none_or(|t| t <= act.at) {
        it.done = false;
        it.done_at = None;
        it.done_by = None;
        if let Some(t) = it.more.todo.as_deref_mut() {
            t.shares = Box::default();
        }
        return true;
    }
    false
}

// ------------------------------------------------------------------ notes

/// An item's note, read from disk.
pub fn read_note(conn: &Connection, item: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT json_extract(more, '$.note') FROM list_item WHERE id = ?1",
        params![item],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
}

/// Writes an item's note, or removes it.
pub fn write_note(conn: &Connection, item: &str, note: Option<&str>) -> rusqlite::Result<()> {
    match note {
        Some(n) => conn.execute(
            "UPDATE list_item SET more = json_set(coalesce(more, '{}'), '$.note', ?2) WHERE id = ?1",
            params![item, n],
        ),
        None => conn.execute(
            "UPDATE list_item SET more = nullif(json_remove(more, '$.note'), '{}') WHERE id = ?1",
            params![item],
        ),
    }
    .map(|_| ())
}

/// The notes of items, by item, for an undo that brings them back.
pub fn notes_of(conn: &Connection, items: &[String]) -> rusqlite::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for id in items {
        if let Some(n) = read_note(conn, id)? {
            out.push((id.clone(), n));
        }
    }
    Ok(out)
}

/// Writes notes back.
pub fn write_notes(conn: &Connection, notes: &[(String, String)]) -> rusqlite::Result<()> {
    for (id, n) in notes {
        write_note(conn, id, Some(n))?;
    }
    Ok(())
}

// ------------------------------------------------------------------ reminders

/// When an item due is reminded of: at its time, or at [`REMIND_HOUR`] of
/// its day.
pub fn remind_at(due: Due, tz: &TimeZone) -> i64 {
    match due {
        Due::Date(d) => tz.at_day_time(d, REMIND_HOUR * 3600),
        Due::At(t) => t,
    }
}

/// Who an item's reminder goes to: the people it is for who may see the
/// list and have not ticked off their share, else everyone of the home who
/// may change the list.
fn recipients(m: &Model, home: &str, list: &str, it: &Item) -> Vec<String> {
    let right = |id: &str| {
        m.people
            .get(id)
            .and_then(|p| crate::building::rights_in(m, p, home))
            .map_or(Right::None, |r| m.right_of(Some(id), &r, list))
    };
    match todo_of(it).filter(|t| !t.people.is_empty()) {
        Some(t) => t
            .people
            .iter()
            .filter(|p| !t.shares.iter().any(|s| s.person == **p))
            .filter(|p| of_home(m, home, p) && right(p) >= Right::See)
            .map(|p| p.to_string())
            .collect(),
        None => m
            .people
            .keys()
            .filter(|p| of_home(m, home, p) && right(p) >= Right::Control)
            .cloned()
            .collect(),
    }
}

/// Sends the reminders of items that fell due: one notification per person
/// and list, in the person's language (`super::words`), its title naming the
/// list and its message the items' texts. During the home's quiet hours they
/// arrive silently, as a rule's do.
pub fn remind(core: &Arc<Core>, due: &[(String, Item)]) {
    if due.is_empty() {
        return;
    }
    let now = now_ms();
    // (person, list) -> the texts, in the order they fell due.
    let mut to: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut names: BTreeMap<String, (String, String)> = BTreeMap::new();
    {
        let m = lock(&core.model);
        for (list, it) in due {
            let Some(d) = m.devices.get(list).filter(|d| d.module == MODULE) else {
                continue;
            };
            names.insert(list.clone(), (d.home.clone(), d.name.clone()));
            for p in recipients(&m, &d.home, list, it) {
                to.entry((p, list.clone())).or_default().push(it.text.clone());
            }
        }
    }
    for ((person, list), texts) in to {
        let Some((home, name)) = names.get(&list) else {
            continue;
        };
        let w = words(&language_of(core, &person));
        let title = w.due_title.replace("{list}", name);
        let mut message = texts
            .iter()
            .take(REMIND_TEXTS)
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        if texts.len() > REMIND_TEXTS {
            message.push_str(" · ");
            message.push_str(
                &w.due_more
                    .replace("{count}", &(texts.len() - REMIND_TEXTS).to_string()),
            );
        }
        let importance = if crate::quiet::silences(core, home, now) {
            "low"
        } else {
            "normal"
        };
        let cause = Cause {
            by: CauseBy::System,
            id: Some(format!("{MODULE}/{list}")),
            parent: None,
        };
        crate::automation::notify_one(
            core,
            home,
            &person,
            Some(&title),
            &message,
            importance,
            &[],
            &cause,
            now,
        );
    }
}

// ------------------------------------------------------------------ today and mine

/// Whether an item is in a person's Today or Mine: to do, and due by the
/// end of today or for them, unless they have ticked off their share.
pub fn in_today(it: &Item, person: &str, tomorrow: i64, tz: &TimeZone) -> bool {
    if it.done {
        return false;
    }
    let (theirs, shared) = todo_of(it).map_or((false, false), |t| {
        (
            t.people.iter().any(|p| **p == *person),
            t.shares.iter().any(|s| *s.person == *person),
        )
    });
    // One kept out of sight until nearer its date is not Mine before then.
    let theirs = theirs && super::more::shown(it, tomorrow, tz);
    !shared && (theirs || it.due.is_some_and(|d| d.moment(tz) < tomorrow))
}

/// The lists a person sees, each as `List` without its items.
pub fn lists_of(core: &Core, p: &Principal) -> Vec<Json> {
    let ids: Vec<String> = {
        let m = lock(&core.model);
        m.devices
            .values()
            .filter(|d| d.module == MODULE && p.device_right(&m, &d.id) >= Right::See)
            .map(|d| d.id.clone())
            .collect()
    };
    ids.iter().filter_map(|id| super::list_json(core, id)).collect()
}

/// A person's Today and Mine across the lists they see (`ListsToday`): the
/// lists, and the items to do due by the end of today or for them, each
/// with its list, the soonest due first, at most [`MAX_TODAY`].
pub fn today_json(core: &Core, p: &Principal) -> Json {
    let lists = lists_of(core, p);
    let now = now_ms();
    let mut found: Vec<(i64, String, Item)> = Vec::new();
    for l in &lists {
        let Some(id) = l["id"].as_str() else { continue };
        let tz = core.device_time_zone(id);
        let tomorrow = tz.at_day_time(tz.local_day(now) + 1, 0);
        let ls = lock(&core.lists);
        for it in ls.items.get(id).map(Vec::as_slice).unwrap_or(&[]) {
            if in_today(it, &p.person, tomorrow, &tz) {
                let at = it.due.map_or(i64::MAX, |d| d.moment(&tz));
                found.push((at, id.to_owned(), it.clone()));
            }
        }
    }
    found.sort_by(|a, b| (a.0, &a.1, a.2.position).cmp(&(b.0, &b.1, b.2.position)));
    found.truncate(MAX_TODAY);
    let items: Vec<Json> = found
        .into_iter()
        .map(|(_, list, it)| {
            let mut v = super::one_json(core, &list, &it);
            v["list"] = json!(list);
            v
        })
        .collect();
    json!({ "lists": lists, "items": items })
}
