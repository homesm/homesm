//! The time items of every calendar a home has (docs/contracts/api.md,
//! "Calendars"; architecture.md, A90, A91 and A94): the one level function
//! every read path goes through ([`seen`]), the rights a calendar's owner
//! gives ([`Sharing::right`]), and the horizon index that timers, values,
//! triggers, rules' functions and today's views read ([`horizon`]).
//!
//! The index holds, per home, the occurrences of every calendar from one
//! day back to 37 days ahead ([`BACK`], [`AHEAD`]), at most
//! [`PER_CALENDAR`] of one calendar and [`IN_ALL`] in all, the earliest
//! kept. Calendars kept in HomeSM fill it from `home.db`, synced ones from
//! their module's `calendar.horizon`; nothing else of an event is held in
//! memory.

use std::collections::HashMap;
use std::sync::Arc;

use homesm_base::time::DAY;
use homesm_protocol::CalendarOccurrence;
use serde_json::{Value as Json, json};

use crate::model::{Model, Right};

/// The index reaches this far back from the start of the home's day.
pub const BACK: i64 = DAY;
/// And this far ahead of it.
pub const AHEAD: i64 = 37 * DAY;
/// Occurrences of one calendar the index takes.
pub const PER_CALENDAR: usize = homesm_protocol::MAX_CALENDAR_OCCURRENCES;
/// Occurrences of one home the index takes.
pub const IN_ALL: usize = 5_000;
/// The text the log, values and topics carry for an item that is not
/// `full` for the whole household, or private.
pub const PRIVATE_TEXT: &str = "(private event)";

/// How much of an item a person sees (`CalendarDetail` in the API).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    /// Its time alone.
    Busy,
    /// Its title, time and place.
    Titles,
    /// Everything.
    Full,
}

impl Detail {
    pub fn as_str(self) -> &'static str {
        match self {
            Detail::Busy => "busy",
            Detail::Titles => "titles",
            Detail::Full => "full",
        }
    }
}

/// A level a calendar's owner gives others (`CalendarLevel` in the API):
/// a [`Detail`], or nothing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Hidden,
    Busy,
    Titles,
    Full,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Hidden => "hidden",
            Level::Busy => "busy",
            Level::Titles => "titles",
            Level::Full => "full",
        }
    }
    pub fn parse(s: &str) -> Option<Level> {
        Some(match s {
            "hidden" => Level::Hidden,
            "busy" => Level::Busy,
            "titles" => Level::Titles,
            "full" => Level::Full,
            _ => return None,
        })
    }
    /// The detail it shows; none for `hidden`.
    pub fn detail(self) -> Option<Detail> {
        match self {
            Level::Hidden => None,
            Level::Busy => Some(Detail::Busy),
            Level::Titles => Some(Detail::Titles),
            Level::Full => Some(Detail::Full),
        }
    }
}

/// Whose a calendar is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// The home's: a device's rights.
    Home,
    /// One person's, a person with a sign-in (`u_…`).
    Person(String),
}

impl Owner {
    pub fn as_str(&self) -> &str {
        match self {
            Owner::Home => "home",
            Owner::Person(p) => p,
        }
    }
    pub fn parse(s: Option<&str>) -> Owner {
        match s {
            None | Some("") | Some("home") => Owner::Home,
            Some(p) => Owner::Person(p.to_owned()),
        }
    }
    pub fn person(&self) -> Option<&str> {
        match self {
            Owner::Home => None,
            Owner::Person(p) => Some(p),
        }
    }
}

/// Who sees a calendar at which level, set by its owner (`CalendarLevels`
/// in the API): everyone else at `others`, a person or a group at their
/// own; a person's own level wins over their groups', the most of their
/// groups' among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Levels {
    pub others: Level,
    pub people: Vec<(String, Level)>,
    pub groups: Vec<(String, Level)>,
}

/// People per calendar in `levels`, and groups (the API's limits).
pub const MAX_LEVEL_PEOPLE: usize = 100;
pub const MAX_LEVEL_GROUPS: usize = 50;

impl Levels {
    /// Everyone at one level.
    pub fn all(level: Level) -> Levels {
        Levels {
            others: level,
            people: Vec::new(),
            groups: Vec::new(),
        }
    }
    /// The level of a person in their groups.
    pub fn of(&self, person: &str, groups: &[String]) -> Level {
        if let Some((_, l)) = self.people.iter().find(|(p, _)| p == person) {
            return *l;
        }
        self.groups
            .iter()
            .filter(|(g, _)| groups.contains(g))
            .map(|(_, l)| *l)
            .max()
            .unwrap_or(self.others)
    }
    /// The lowest level anyone of the household has.
    pub fn lowest(&self) -> Level {
        self.people
            .iter()
            .chain(self.groups.iter())
            .map(|(_, l)| *l)
            .fold(self.others, Level::min)
    }
    pub fn json(&self) -> Json {
        let mut v = json!({ "others": self.others.as_str() });
        if !self.people.is_empty() {
            v["people"] = Json::Object(
                self.people
                    .iter()
                    .map(|(p, l)| (p.clone(), json!(l.as_str())))
                    .collect(),
            );
        }
        if !self.groups.is_empty() {
            v["groups"] = Json::Object(
                self.groups
                    .iter()
                    .map(|(g, l)| (g.clone(), json!(l.as_str())))
                    .collect(),
            );
        }
        v
    }
    /// `CalendarLevels` as JSON; `None` for one that is not.
    pub fn from_json(v: &Json) -> Option<Levels> {
        let o = v.as_object()?;
        if o.keys()
            .any(|k| !matches!(k.as_str(), "others" | "people" | "groups"))
        {
            return None;
        }
        let others = Level::parse(o.get("others")?.as_str()?)?;
        let map = |k: &str, prefix: &str, max: usize| -> Option<Vec<(String, Level)>> {
            let Some(m) = o.get(k) else {
                return Some(Vec::new());
            };
            let m = m.as_object()?;
            if m.len() > max {
                return None;
            }
            m.iter()
                .map(|(id, l)| {
                    (id.starts_with(prefix) && id.len() <= 64)
                        .then_some(())
                        .and_then(|_| Level::parse(l.as_str()?).map(|l| (id.clone(), l)))
                })
                .collect()
        };
        Some(Levels {
            others,
            people: map("people", "u_", MAX_LEVEL_PEOPLE)?,
            groups: map("groups", "g_", MAX_LEVEL_GROUPS)?,
        })
    }
}

/// Who besides a personal calendar's owner may add to it and change its
/// events (`CalendarGrants`): people and groups who see it at `full`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    pub people: Vec<String>,
    pub groups: Vec<String>,
}

impl Grants {
    pub fn is_empty(&self) -> bool {
        self.people.is_empty() && self.groups.is_empty()
    }
    pub fn json(&self) -> Json {
        let mut edit = json!({});
        if !self.people.is_empty() {
            edit["people"] = json!(self.people);
        }
        if !self.groups.is_empty() {
            edit["groups"] = json!(self.groups);
        }
        json!({ "edit": edit })
    }
    pub fn from_json(v: &Json) -> Option<Grants> {
        let o = v.as_object()?;
        if o.keys().any(|k| k != "edit") {
            return None;
        }
        let Some(edit) = o.get("edit") else {
            return Some(Grants::default());
        };
        let e = edit.as_object()?;
        if e.keys().any(|k| !matches!(k.as_str(), "people" | "groups")) {
            return None;
        }
        let list = |k: &str, prefix: &str, max: usize| -> Option<Vec<String>> {
            let Some(l) = e.get(k) else {
                return Some(Vec::new());
            };
            let l = l.as_array()?;
            if l.len() > max {
                return None;
            }
            let mut out: Vec<String> = Vec::new();
            for x in l {
                let s = x.as_str().filter(|s| s.starts_with(prefix) && s.len() <= 64)?;
                if out.iter().any(|o| o == s) {
                    return None;
                }
                out.push(s.to_owned());
            }
            Some(out)
        };
        Some(Grants {
            people: list("people", "u_", MAX_LEVEL_PEOPLE)?,
            groups: list("groups", "g_", MAX_LEVEL_GROUPS)?,
        })
    }
}

/// What of a calendar its owner shares, shared by every item of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sharing {
    pub owner: Owner,
    /// The people the calendar is for (a child's calendar: the child).
    pub people: Vec<String>,
    pub levels: Levels,
    /// A personal calendar's `edit` grants.
    pub grants: Grants,
    /// AI assistants and models may read a personal calendar.
    pub ai: bool,
    /// Speakers may say a personal calendar's events.
    pub speakers: bool,
    /// A personal calendar kept in HomeSM goes in the home's package.
    pub package: bool,
    /// Marked by an administrator (a calendar kept in HomeSM only).
    pub trusted: bool,
    /// Its owner left the home: hidden from everyone until an
    /// administrator keeps it as a home calendar or it is deleted.
    pub hidden: bool,
}

impl Sharing {
    /// A home calendar seen at `full` by whoever sees its device, as every
    /// calendar from before owners is.
    pub fn home() -> Sharing {
        Sharing {
            owner: Owner::Home,
            people: Vec::new(),
            levels: Levels::all(Level::Full),
            grants: Grants::default(),
            ai: false,
            speakers: false,
            package: false,
            trusted: false,
            hidden: false,
        }
    }

    pub fn personal(&self) -> bool {
        matches!(self.owner, Owner::Person(_))
    }

    /// Whether this person owns the calendar.
    pub fn owned_by(&self, person: Option<&str>) -> bool {
        matches!((&self.owner, person), (Owner::Person(o), Some(p)) if o == p)
    }

    /// The level a person (in these groups) sees the calendar at, before
    /// any item's own cap; `None` for nobody in particular (a rule nobody
    /// saved, the household as a whole), who sees `others`. Its owner sees
    /// it whole, and so do the people it is for (a child's calendar: the
    /// child) unless its levels name that person with a level of their own.
    pub fn level(&self, person: Option<&str>, groups: &[String]) -> Level {
        if self.hidden {
            return Level::Hidden;
        }
        match person {
            Some(p) if self.owned_by(Some(p)) => Level::Full,
            Some(p)
                if self.people.iter().any(|x| x == p) && !self.levels.people.iter().any(|(x, _)| x == p) =>
            {
                Level::Full
            }
            Some(p) => self.levels.of(p, groups),
            None => self.levels.others,
        }
    }

    /// The right a person has on the calendar's device, from the right
    /// the home's device rights give (`device`): a home calendar keeps
    /// them, except for someone its levels hide it from; a personal one
    /// gives its owner Configure, Control to its `edit` grants among those
    /// who see it at `full`, See to everyone else who sees it at `busy` or
    /// above, and nothing to the rest, administrators included.
    pub fn right(&self, person: Option<&str>, groups: &[String], device: Right) -> Right {
        if self.hidden {
            return Right::None;
        }
        let level = self.level(person, groups);
        match &self.owner {
            Owner::Home => {
                if level == Level::Hidden {
                    Right::None
                } else {
                    device
                }
            }
            Owner::Person(_) if self.owned_by(person) => Right::Configure,
            Owner::Person(_) => {
                let Some(p) = person else {
                    return Right::None;
                };
                match level {
                    Level::Hidden => Right::None,
                    Level::Full
                        if self.grants.people.iter().any(|x| x == p)
                            || self.grants.groups.iter().any(|g| groups.contains(g)) =>
                    {
                        Right::Control
                    }
                    _ => Right::See,
                }
            }
        }
    }

    /// Whether the person is one of an item's owners, who see it whole
    /// even when it is private: a personal calendar's owner; in a home
    /// calendar the item's creator and its people.
    pub fn owns_item(&self, person: Option<&str>, item: &Item) -> bool {
        let Some(p) = person else { return false };
        match &self.owner {
            Owner::Person(o) => o == p,
            Owner::Home => item.created_by.as_deref() == Some(p) || item.people.iter().any(|x| x == p),
        }
    }
}

/// Where an item is shown, which decides what of it may reach there
/// (api.md, "Owners, levels and rights": surfaces).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The API and the page, for the person who asks.
    App,
    /// A wall panel, at the level of the person it is signed in as.
    Panel,
    /// A speaker: nothing of a personal calendar unless `speakers`, a home
    /// calendar at most at `levels.others`, a private event at `busy`.
    Speaker,
    /// A group chat: nothing of a personal calendar.
    GroupChat,
    /// An AI assistant or model: a personal calendar only with `ai`.
    Ai,
    /// A phone's calendar app over CalDAV.
    CalDav,
    /// A calendar's feed, at the feed's level.
    Feed,
    /// A rule, at the level of the person who saved it.
    Rule,
    /// The activity log, values, history and topics: the text only of an
    /// item `full` for the whole household and not private.
    Log,
}

/// Who reads an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    /// The person (`u_…`); none for a rule nobody saved, or the household
    /// as a whole on [`Surface::Log`].
    pub person: Option<String>,
    /// That person's groups (`g_…`), for the levels given to groups.
    pub groups: Vec<String>,
    /// The home's lists the person may see: an event's link to any other
    /// is left out ([`seen`]). None for nobody in particular.
    pub lists: Vec<String>,
}

impl Viewer {
    /// Nobody in particular: the household as a whole, a rule nobody saved.
    pub fn nobody() -> Viewer {
        Viewer {
            person: None,
            groups: Vec::new(),
            lists: Vec::new(),
        }
    }
    /// A person of a home, with their groups there (their groups' own
    /// groups included) and the lists they may see.
    pub fn of(m: &Model, home: &str, person: &str) -> Viewer {
        Viewer {
            person: Some(person.to_owned()),
            groups: Viewer::groups_of(m, home, person),
            lists: lists_seen(m, home, Some(person)),
        }
    }
    /// A person's groups in a home, their groups' own groups included.
    pub fn groups_of(m: &Model, home: &str, person: &str) -> Vec<String> {
        let scope = crate::groups::scope(m, home);
        m.groups
            .all_of(&scope, person)
            .into_iter()
            .map(|g| g.id.clone())
            .collect()
    }
}

/// The lists of a home a person may see (`see` on the list's device);
/// every list of the home for nobody in particular (a rule nobody saved,
/// which runs as the home's administrator).
pub fn lists_seen(m: &Model, home: &str, person: Option<&str>) -> Vec<String> {
    let rights = person.and_then(|p| {
        m.people
            .get(p)
            .and_then(|x| crate::building::rights_in(m, x, home))
            .map(|r| crate::building::narrowed_to(m, &r, home))
    });
    let mut out: Vec<String> = m
        .devices
        .values()
        .filter(|d| d.module == crate::lists::MODULE && d.home == home)
        .filter(|d| match (person, &rights) {
            (None, _) => true,
            (Some(p), Some(r)) => m.right_of(Some(p), r, &d.id) >= Right::See,
            (Some(_), None) => false,
        })
        .map(|d| d.id.clone())
        .collect();
    out.sort();
    out
}

/// What HomeSM keeps of an event that no account, feed or phone gets: its
/// icon, its star and the lists it links (`icon`, `star`, `lists`). They
/// follow its title: seen at `titles` and above, and a link only by those
/// who may see its list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// An emoji or a sign of at most [`MAX_ICON`] characters.
    pub icon: Option<String>,
    /// Counted down in the Kids view.
    pub star: bool,
    /// The home's lists it links (devices), at most [`MAX_LISTS`].
    pub lists: Vec<String>,
}

/// Lists one event links, those a viewer may not see included.
pub const MAX_LISTS: usize = 3;
/// Characters of an event's icon, as a chore's.
pub const MAX_ICON: usize = 16;

impl Marks {
    pub fn is_empty(&self) -> bool {
        self.icon.is_none() && !self.star && self.lists.is_empty()
    }
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// An occurrence of an event of a calendar.
    Event,
    /// A day of a holiday layer.
    Holiday,
}

/// One thing in time, from any calendar, whole: what [`seen`] cuts to a
/// viewer's level (`TimeItem` in the API). Times are milliseconds since
/// 1970 (UTC).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    /// A device (`d_…`), or a holiday layer (`holidays:<area>`).
    pub calendar: String,
    pub event: String,
    /// The event's id, `~` and the occurrence's original start.
    pub occurrence: String,
    pub uid: Option<String>,
    pub starts: i64,
    pub ends: i64,
    pub all_day: bool,
    pub zone: Option<String>,
    pub title: Option<String>,
    pub place: Option<String>,
    pub place_zone: Option<String>,
    /// Where its place is on the map: with `place`, at `titles` and above.
    pub place_point: Option<homesm_ical::kept::Point>,
    /// The zone its end was written in, when it is not `zone`'s.
    pub end_zone: Option<String>,
    pub people: Vec<String>,
    /// Its icon, star and linked lists: HomeSM's own.
    pub marks: Marks,
    pub tags: Vec<String>,
    /// `confirmed`, `tentative` or `cancelled`.
    pub status: Option<String>,
    pub busy: bool,
    pub private: bool,
    /// Its own reminders, in minutes before it starts: at `full` only.
    pub reminders: Vec<u32>,
    /// Who made it: an owner of a private event in a home calendar.
    pub created_by: Option<String>,
    pub colour: Option<String>,
    /// The rule and run that wrote it.
    pub origin: Option<homesm_base::Cause>,
    pub meeting: bool,
    /// A meeting of a synced calendar that the account's own attendee
    /// declined: shown only to those who ask for declined meetings.
    pub declined: bool,
    pub repeats: bool,
    pub changed: bool,
    /// The other calendars that hold it.
    pub also_in: Vec<String>,
    /// Where it lives: kept in HomeSM, or synced.
    pub synced: bool,
    /// The level this item is seen at, once [`seen`] has cut it.
    pub detail: Detail,
    pub sharing: Arc<Sharing>,
}

/// One occurrence the horizon index holds, of any calendar: what its module
/// or `home.db` gave, the calendar it is in and the people the core keeps
/// for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    pub calendar: String,
    pub occurrence: CalendarOccurrence,
    pub people: Vec<String>,
    /// Its icon, star and linked lists, which the core keeps (an event kept
    /// in HomeSM in its row, a synced one in `calendar_synced`).
    pub marks: Marks,
    /// Who made it, for an event kept in HomeSM: one of a private event's
    /// owners in a home calendar.
    pub created_by: Option<String>,
    /// One of the home's zones its place is in: kept with an event kept in
    /// HomeSM, or by the core beside a synced event.
    pub place_zone: Option<String>,
    /// Where its place is: kept with an event kept in HomeSM, or by the
    /// core beside a synced event ("Find on the map").
    pub place_point: Option<homesm_ical::kept::Point>,
    /// An event kept in HomeSM: the zone its end was written in.
    pub end_zone: Option<String>,
}

/// Which occurrences a reader of the index wants; each empty or left out
/// is any. Words in a title, a place's text and anything else read at a
/// level are matched after [`seen`], on what the reader sees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Devices and holiday layers.
    pub calendars: Vec<String>,
    pub people: Vec<String>,
    pub tags: Vec<String>,
    pub all_day: Option<bool>,
    pub busy: Option<bool>,
    /// `confirmed`, `tentative`, `cancelled`.
    pub status: Vec<String>,
    /// Copies of HomeSM events (`copy_of`) too; a reader that makes moments
    /// leaves them out.
    pub copies: bool,
    /// Only occurrences with a reminder of their own: the reminders' planner
    /// makes no other one whole.
    pub reminders: bool,
}

impl Filter {
    fn takes(&self, o: &Slot) -> bool {
        (self.calendars.is_empty() || self.calendars.iter().any(|c| **c == *o.calendar))
            && (self.people.is_empty() || o.people().iter().any(|p| self.people.contains(p)))
            && (self.tags.is_empty() || o.tags().iter().any(|t| self.tags.contains(t)))
            && self.all_day.is_none_or(|a| a == o.has(ALL_DAY))
            && self.busy.is_none_or(|b| b == o.busy().unwrap_or(true))
            && (self.status.is_empty() || self.status.iter().any(|s| s == o.status().unwrap_or("confirmed")))
            && (self.copies || o.copy_of().is_none())
            && (!self.reminders || o.has_reminders())
    }
}

// What a [`Slot`] says in its flags.
const ALL_DAY: u16 = 1;
/// `busy` given as false, or as true.
const BUSY_NO: u16 = 1 << 1;
const BUSY_YES: u16 = 1 << 2;
const PRIVATE: u16 = 1 << 3;
const MEETING: u16 = 1 << 4;
const DECLINED: u16 = 1 << 5;
const REPEATS: u16 = 1 << 6;
const CHANGED: u16 = 1 << 7;
const TENTATIVE: u16 = 1 << 8;
const CANCELLED: u16 = 1 << 9;
const STAR: u16 = 1 << 10;
const HAS_UID: u16 = 1 << 11;
const HAS_TITLE: u16 = 1 << 12;
/// The event's id is the start of the occurrence's.
const EVENT_IN_ID: u16 = 1 << 13;

/// One occurrence as the index holds it, small (A91): its times, its
/// calendar and its ids at hand for the index's own work and the readers'
/// filters; its ids, uid and title in one allocation; its calendar, and
/// its zone, creator, people and reminders ([`Context`]), shared with the
/// other occurrences that have the same; and what most occurrences have
/// none of behind one pointer. A reader gets it back whole, as an
/// [`Occurrence`].
#[derive(Debug, Clone)]
struct Slot {
    starts: i64,
    ends: i64,
    calendar: Arc<str>,
    /// The event's id when it is not the start of the occurrence's, the
    /// occurrence's id, the uid, then the title.
    text: Box<str>,
    /// The lengths in `text` of the event's id, the occurrence's id and
    /// the uid.
    event: u16,
    id: u16,
    uid: u16,
    flags: u16,
    context: Option<Arc<Context>>,
    more: Option<Box<More>>,
}

/// What the occurrences of one calendar mostly have alike, shared among
/// them: the zone, who made the event (one kept in HomeSM), its people and
/// its reminders.
#[derive(Debug, Default, PartialEq)]
struct Context {
    zone: Option<Box<str>>,
    created_by: Option<Box<str>>,
    people: Box<[String]>,
    reminders: Box<[u32]>,
}

/// What few occurrences have, of a [`Slot`].
#[derive(Debug, Clone, Default, PartialEq)]
struct More {
    /// Ids too long for a slot's lengths: the event's, the occurrence's
    /// and the uid.
    ids: Option<(String, String, Option<String>)>,
    place: Option<String>,
    tags: Vec<String>,
    /// A status other than `confirmed`, `tentative` and `cancelled`.
    status: Option<String>,
    colour: Option<String>,
    copy_of: Option<String>,
    origin: Option<homesm_base::Cause>,
    attendees: Vec<String>,
    icon: Option<String>,
    lists: Vec<String>,
    place_zone: Option<String>,
    place_point: Option<homesm_ical::kept::Point>,
    end_zone: Option<String>,
}

/// Calendars' ids and [`Context`]s one home's index shares among its
/// occurrences, at most this many of each; one past it is held by its
/// occurrences alone.
const SHARED: usize = 64;

#[derive(Debug, Default)]
struct Shared {
    texts: Vec<Arc<str>>,
    contexts: Vec<Arc<Context>>,
}

impl Shared {
    fn text(&mut self, s: &str) -> Arc<str> {
        if let Some(a) = self.texts.iter().find(|a| ***a == *s) {
            return a.clone();
        }
        let a: Arc<str> = Arc::from(s);
        if self.texts.len() < SHARED {
            self.texts.push(a.clone());
        }
        a
    }

    fn context(&mut self, c: Context) -> Option<Arc<Context>> {
        if c == Context::default() {
            return None;
        }
        if let Some(a) = self.contexts.iter().find(|a| ***a == c) {
            return Some(a.clone());
        }
        let a = Arc::new(c);
        if self.contexts.len() < SHARED {
            self.contexts.push(a.clone());
        }
        Some(a)
    }

    /// Lets go of what no occurrence holds any more.
    fn prune(&mut self) {
        self.texts.retain(|a| Arc::strong_count(a) > 1);
        self.contexts.retain(|a| Arc::strong_count(a) > 1);
    }
}

impl Slot {
    fn new(o: Occurrence, shared: &mut Shared) -> Slot {
        let Occurrence {
            calendar,
            occurrence: c,
            people,
            marks,
            created_by,
            place_zone,
            place_point,
            end_zone,
        } = o;
        let mut flags = 0;
        for (on, f) in [
            (c.all_day, ALL_DAY),
            (c.busy == Some(false), BUSY_NO),
            (c.busy == Some(true), BUSY_YES),
            (c.private, PRIVATE),
            (c.meeting, MEETING),
            (c.declined, DECLINED),
            (c.repeats, REPEATS),
            (c.changed, CHANGED),
            (marks.star, STAR),
            (c.uid.is_some(), HAS_UID),
            (c.title.is_some(), HAS_TITLE),
        ] {
            if on {
                flags |= f;
            }
        }
        let status = match c.status.as_deref() {
            Some("tentative") => {
                flags |= TENTATIVE;
                None
            }
            Some("cancelled") => {
                flags |= CANCELLED;
                None
            }
            _ => c.status.clone(),
        };
        let mut more = More {
            place: c.place,
            tags: c.tags,
            status,
            colour: c.colour,
            copy_of: c.copy_of,
            origin: c.origin,
            attendees: c.attendees,
            icon: marks.icon,
            lists: marks.lists,
            place_zone,
            place_point,
            end_zone,
            ..More::default()
        };
        let title = c.title.unwrap_or_default();
        let max = usize::from(u16::MAX);
        let uid_len = c.uid.as_ref().map_or(0, String::len);
        let mut text = String::new();
        let (mut event, mut id, mut uid) = (0u16, 0u16, 0u16);
        if c.event.len() > max || c.occurrence.len() > max || uid_len > max {
            more.ids = Some((c.event, c.occurrence, c.uid));
            flags &= !HAS_UID;
        } else {
            if c.occurrence.starts_with(&c.event) {
                flags |= EVENT_IN_ID;
            } else {
                text.push_str(&c.event);
            }
            text.push_str(&c.occurrence);
            text.push_str(c.uid.as_deref().unwrap_or_default());
            // Each within u16::MAX, as just looked at.
            event = c.event.len() as u16;
            id = c.occurrence.len() as u16;
            uid = uid_len as u16;
        }
        text.push_str(&title);
        Slot {
            starts: c.starts,
            ends: c.ends,
            calendar: shared.text(&calendar),
            text: text.into_boxed_str(),
            event,
            id,
            uid,
            flags,
            context: shared.context(Context {
                zone: c.zone.map(String::into_boxed_str),
                created_by: created_by.map(String::into_boxed_str),
                people: people.into_boxed_slice(),
                reminders: c.reminders.into_boxed_slice(),
            }),
            more: (more != More::default()).then(|| Box::new(more)),
        }
    }

    fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }

    fn ids(&self) -> Option<&(String, String, Option<String>)> {
        self.more.as_ref().and_then(|m| m.ids.as_ref())
    }

    /// Where the occurrence's id starts in `text`.
    fn id_at(&self) -> usize {
        if self.has(EVENT_IN_ID) {
            0
        } else {
            usize::from(self.event)
        }
    }

    fn part(&self, from: usize, len: usize) -> &str {
        self.text.get(from..from + len).unwrap_or_default()
    }

    fn id(&self) -> &str {
        match self.ids() {
            Some((_, id, _)) => id,
            None => self.part(self.id_at(), usize::from(self.id)),
        }
    }

    fn event(&self) -> &str {
        match self.ids() {
            Some((event, _, _)) => event,
            None => self.part(0, usize::from(self.event)),
        }
    }

    fn uid(&self) -> Option<&str> {
        match self.ids() {
            Some((_, _, uid)) => uid.as_deref(),
            None => self
                .has(HAS_UID)
                .then(|| self.part(self.id_at() + usize::from(self.id), usize::from(self.uid))),
        }
    }

    fn title(&self) -> Option<&str> {
        let at = match self.ids() {
            Some(_) => 0,
            None => self.id_at() + usize::from(self.id) + usize::from(self.uid),
        };
        self.has(HAS_TITLE)
            .then(|| self.text.get(at..).unwrap_or_default())
    }

    fn status(&self) -> Option<&str> {
        if self.has(TENTATIVE) {
            Some("tentative")
        } else if self.has(CANCELLED) {
            Some("cancelled")
        } else {
            self.more.as_ref().and_then(|m| m.status.as_deref())
        }
    }

    fn busy(&self) -> Option<bool> {
        if self.has(BUSY_NO) {
            Some(false)
        } else if self.has(BUSY_YES) {
            Some(true)
        } else {
            None
        }
    }

    fn people(&self) -> &[String] {
        self.context.as_deref().map_or(&[], |c| &c.people)
    }

    fn tags(&self) -> &[String] {
        self.more.as_ref().map_or(&[], |m| m.tags.as_slice())
    }

    fn copy_of(&self) -> Option<&str> {
        self.more.as_ref().and_then(|m| m.copy_of.as_deref())
    }

    fn has_reminders(&self) -> bool {
        self.context.as_deref().is_some_and(|x| !x.reminders.is_empty())
    }

    /// The occurrence whole, as it was put in.
    fn whole(&self) -> Occurrence {
        let more = self.more.as_deref();
        let mut c = CalendarOccurrence::new(self.id(), self.event(), self.starts, self.ends);
        c.uid = self.uid().map(str::to_owned);
        c.all_day = self.has(ALL_DAY);
        let context = self.context.as_deref();
        c.zone = context.and_then(|x| x.zone.as_deref()).map(str::to_owned);
        c.title = self.title().map(str::to_owned);
        c.place = more.and_then(|m| m.place.clone());
        c.tags = self.tags().to_vec();
        c.status = self.status().map(str::to_owned);
        c.busy = self.busy();
        c.private = self.has(PRIVATE);
        c.meeting = self.has(MEETING);
        c.declined = self.has(DECLINED);
        c.repeats = self.has(REPEATS);
        c.changed = self.has(CHANGED);
        c.reminders = context.map(|x| x.reminders.to_vec()).unwrap_or_default();
        c.colour = more.and_then(|m| m.colour.clone());
        c.copy_of = more.and_then(|m| m.copy_of.clone());
        c.origin = more.and_then(|m| m.origin.clone());
        c.attendees = more.map(|m| m.attendees.clone()).unwrap_or_default();
        Occurrence {
            calendar: self.calendar.to_string(),
            occurrence: c,
            people: self.people().to_vec(),
            marks: Marks {
                icon: more.and_then(|m| m.icon.clone()),
                star: self.has(STAR),
                lists: more.map(|m| m.lists.clone()).unwrap_or_default(),
            },
            created_by: context.and_then(|x| x.created_by.as_deref()).map(str::to_owned),
            place_zone: more.and_then(|m| m.place_zone.clone()),
            place_point: more.and_then(|m| m.place_point),
            end_zone: more.and_then(|m| m.end_zone.clone()),
        }
    }
}

/// The horizon index of one home: every calendar's occurrences from one
/// day back to 37 days ahead, at most 500 a calendar and 5,000 in all,
/// each held small ([`Slot`]) and given back whole.
#[derive(Debug, Default)]
pub struct HomeHorizon {
    occurrences: Vec<Slot>,
    /// The window it holds, from the start of the day before the home's
    /// today.
    pub from: i64,
    pub to: i64,
    /// Occurrences a cap left out, by calendar.
    left_out: HashMap<String, u32>,
    shared: Shared,
}

impl HomeHorizon {
    /// Every occurrence it holds.
    pub fn len(&self) -> usize {
        self.occurrences.len()
    }
    pub fn is_empty(&self) -> bool {
        self.occurrences.is_empty()
    }
    /// What the caps left out of a calendar.
    pub fn left_out(&self, calendar: &str) -> u32 {
        self.left_out.get(calendar).copied().unwrap_or(0)
    }
    /// The occurrences of one calendar, the earliest first, whole.
    pub fn of_calendar<'a>(&'a self, calendar: &'a str) -> impl Iterator<Item = Occurrence> + 'a {
        self.occurrences
            .iter()
            .filter(move |o| *o.calendar == *calendar)
            .map(Slot::whole)
    }
    /// The first occurrence of an event of a calendar, whole.
    pub fn first_of_event(&self, calendar: &str, event: &str) -> Option<Occurrence> {
        self.occurrences
            .iter()
            .find(|o| *o.calendar == *calendar && o.event() == event)
            .map(Slot::whole)
    }
    /// How many occurrences of a calendar it holds.
    pub fn count_of(&self, calendar: &str) -> usize {
        self.occurrences
            .iter()
            .filter(|o| *o.calendar == *calendar)
            .count()
    }
    /// Every calendar it holds occurrences of.
    pub fn calendars(&self) -> Vec<String> {
        let mut c: Vec<String> = self.occurrences.iter().map(|o| o.calendar.to_string()).collect();
        c.sort();
        c.dedup();
        c
    }

    /// Puts a calendar's occurrences in place of the ones it had, the
    /// earliest first, within the caps; answers what the caps left out
    /// (`extra` more that its source left out already).
    pub fn set_calendar(&mut self, calendar: &str, list: Vec<Occurrence>, extra: u32) -> u32 {
        self.occurrences.retain(|o| *o.calendar != *calendar);
        let mut list = self.slots(list);
        list.sort_by(order);
        let room = IN_ALL.saturating_sub(self.occurrences.len()).min(PER_CALENDAR);
        let mut cut = extra;
        if list.len() > room {
            cut += (list.len() - room) as u32;
            list.truncate(room);
        }
        self.insert_sorted(list);
        self.set_left_out(calendar, cut);
        cut
    }

    /// Puts or replaces occurrences by id, and takes others out, within
    /// the caps (`calendar.horizon`'s `upsert` and `remove`).
    pub fn change(&mut self, calendar: &str, upsert: Vec<Occurrence>, remove: &[String]) -> u32 {
        {
            let ids: std::collections::HashSet<&str> = upsert
                .iter()
                .map(|o| o.occurrence.occurrence.as_str())
                .chain(remove.iter().map(String::as_str))
                .collect();
            self.occurrences
                .retain(|o| *o.calendar != *calendar || !ids.contains(o.id()));
        }
        let have = self.count_of(calendar);
        let room = PER_CALENDAR
            .saturating_sub(have)
            .min(IN_ALL.saturating_sub(self.occurrences.len()));
        let mut list = self.slots(upsert);
        list.sort_by(order);
        let mut cut = self.left_out(calendar);
        if list.len() > room {
            cut += (list.len() - room) as u32;
            list.truncate(room);
        }
        self.insert_sorted(list);
        self.set_left_out(calendar, cut);
        cut
    }

    /// Takes an event's occurrences out (all of its ids start with it).
    pub fn remove_event(&mut self, calendar: &str, event: &str) {
        self.occurrences
            .retain(|o| *o.calendar != *calendar || o.event() != event);
        self.trim();
    }

    /// Takes a calendar out.
    pub fn remove_calendar(&mut self, calendar: &str) {
        self.occurrences.retain(|o| *o.calendar != *calendar);
        self.left_out.remove(calendar);
        self.trim();
    }

    /// Moves the window on: what ended before its new start goes.
    pub fn slide(&mut self, from: i64, to: i64) {
        self.from = from;
        self.to = to;
        self.occurrences
            .retain(|o| (o.ends > from || o.starts >= from) && o.starts < to);
        self.trim();
    }

    /// Those of `list` that end after the window's start, held small.
    fn slots(&mut self, list: Vec<Occurrence>) -> Vec<Slot> {
        let from = self.from;
        list.into_iter()
            .filter(|o| o.occurrence.ends > from || o.occurrence.starts >= from)
            .map(|o| Slot::new(o, &mut self.shared))
            .collect()
    }

    fn set_left_out(&mut self, calendar: &str, cut: u32) {
        if cut == 0 {
            self.left_out.remove(calendar);
        } else {
            self.left_out.insert(calendar.to_owned(), cut);
        }
    }

    fn insert_sorted(&mut self, list: Vec<Slot>) {
        if !list.is_empty() {
            // Room for what comes, not for twice what is there.
            self.occurrences.reserve_exact(list.len());
            self.occurrences.extend(list);
            self.occurrences.sort_by(order);
        }
        self.trim();
    }

    /// Gives back the room of what went, and lets go of what is shared
    /// that no occurrence holds any more.
    fn trim(&mut self) {
        let (len, cap) = (self.occurrences.len(), self.occurrences.capacity());
        if cap > len + len / 4 + 16 {
            self.occurrences.shrink_to_fit();
        }
        self.shared.prune();
    }
}

fn order(a: &Slot, b: &Slot) -> std::cmp::Ordering {
    (a.starts, a.ends, &*a.calendar, a.id()).cmp(&(b.starts, b.ends, &*b.calendar, b.id()))
}

/// What of `item` reaches `viewer` on `surface`: the item at the viewer's
/// level, with what is beyond it left out, or nothing at all (a calendar
/// they see at `hidden`, a personal calendar a speaker, a group chat or an
/// AI may not have). Every read path goes through it.
pub fn seen(viewer: &Viewer, surface: Surface, item: &Item) -> Option<Item> {
    let s = &item.sharing;
    if item.kind == ItemKind::Holiday {
        let mut out = item.clone();
        out.detail = Detail::Full;
        return Some(out);
    }
    let level = match surface {
        Surface::Speaker if s.personal() && !s.speakers => return None,
        Surface::GroupChat if s.personal() => return None,
        Surface::Ai if s.personal() && !s.ai => return None,
        Surface::Rule if s.personal() && viewer.person.is_none() => return None,
        // The household as a whole: the level everyone has.
        Surface::Log => {
            if s.personal() || s.hidden {
                Level::Busy
            } else {
                s.levels.lowest().max(Level::Busy)
            }
        }
        // Everyone in the room hears a speaker: a home calendar at most at
        // what the household as a whole sees.
        Surface::Speaker if !s.personal() => s
            .level(viewer.person.as_deref(), &viewer.groups)
            .min(s.levels.others),
        _ => s.level(viewer.person.as_deref(), &viewer.groups),
    };
    let mut detail = level.detail()?;
    // Nor does a speaker say a private event, whoever asks.
    let owner =
        !matches!(surface, Surface::Log | Surface::Speaker) && s.owns_item(viewer.person.as_deref(), item);
    if item.private && !owner {
        detail = detail.min(Detail::Busy);
    }
    let mut out = cut(item, detail);
    match surface {
        // A phone's calendar app, a feed and the log never get them.
        Surface::CalDav | Surface::Feed | Surface::Log => out.marks = Marks::default(),
        _ => out.marks.lists.retain(|l| viewer.lists.contains(l)),
    }
    Some(out)
}

/// An item cut to a detail: at `titles` without its people, tags,
/// reminders, origin and creator; at `busy` also without its title, place,
/// place's zone and point, its end's zone, its icon, star and lists.
pub fn cut(item: &Item, detail: Detail) -> Item {
    let mut out = item.clone();
    out.detail = detail;
    if detail < Detail::Full {
        out.people.clear();
        out.tags.clear();
        out.reminders.clear();
        out.origin = None;
        out.created_by = None;
    }
    if detail < Detail::Titles {
        out.title = None;
        out.place = None;
        out.place_zone = None;
        out.place_point = None;
        out.end_zone = None;
        out.marks = Marks::default();
    }
    out
}

/// The occurrences of `home`'s index that overlap `from` to `to` and match
/// `filter`, the earliest first, whole: a reader passes each through
/// [`seen`] before any of it reaches a person.
pub fn horizon<'a>(
    home: &'a HomeHorizon,
    from: i64,
    to: i64,
    filter: &'a Filter,
) -> impl Iterator<Item = Occurrence> + 'a {
    home.occurrences
        .iter()
        .filter(move |o| {
            o.starts < to && (o.ends > from || (o.ends == o.starts && o.starts >= from)) && filter.takes(o)
        })
        .map(Slot::whole)
}

/// An item made from an occurrence of the index or a range, whole.
pub fn item_of(o: &Occurrence, sharing: &Arc<Sharing>, colour: Option<&str>, synced: bool) -> Item {
    item_from(o.clone(), sharing, colour, synced)
}

/// [`item_of`], taking the occurrence: what the index gives back whole is
/// moved into the item, not copied again.
pub fn item_from(o: Occurrence, sharing: &Arc<Sharing>, colour: Option<&str>, synced: bool) -> Item {
    let Occurrence {
        calendar,
        occurrence: c,
        people,
        marks,
        created_by,
        place_zone,
        place_point,
        end_zone,
    } = o;
    Item {
        kind: ItemKind::Event,
        calendar,
        event: c.event,
        occurrence: c.occurrence,
        uid: c.uid,
        starts: c.starts,
        ends: c.ends,
        all_day: c.all_day,
        zone: c.zone,
        title: c.title,
        place: c.place,
        place_zone,
        place_point,
        end_zone,
        people,
        marks,
        tags: c.tags,
        status: c.status,
        busy: c.busy.unwrap_or(true),
        private: c.private,
        reminders: c.reminders,
        created_by,
        colour: c.colour.or_else(|| colour.map(str::to_owned)),
        origin: c.origin,
        meeting: c.meeting,
        declined: c.declined,
        repeats: c.repeats,
        changed: c.changed,
        also_in: Vec::new(),
        synced,
        detail: Detail::Full,
        sharing: sharing.clone(),
    }
}

/// The text the log, values and topics carry of an item: its title when
/// it is `full` for the whole household and not private, else
/// [`PRIVATE_TEXT`].
pub fn log_text(item: &Item) -> String {
    match seen(&Viewer::nobody(), Surface::Log, item) {
        Some(i) if i.detail == Detail::Full => i.title.unwrap_or_default(),
        _ => PRIVATE_TEXT.to_owned(),
    }
}

/// The calendar right of a person on a device, when the device is a
/// calendar: [`Sharing::right`] over the right the home's device rights
/// give. `None` for any other device.
pub fn device_right(m: &Model, person: Option<&str>, device: &str, given: Right) -> Option<Right> {
    let s = m.calendars.get(device)?;
    // Its owner left: only administrators see it, at busy, to keep it as a
    // home calendar.
    if s.hidden {
        return Some(if given >= Right::Administer {
            Right::See
        } else {
            Right::None
        });
    }
    let groups = match person {
        Some(p) if !s.levels.groups.is_empty() || !s.grants.groups.is_empty() => {
            Viewer::groups_of(m, m.device_home(device).unwrap_or_default(), p)
        }
        _ => Vec::new(),
    };
    Some(s.right(person, &groups, given))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(sharing: Sharing, private: bool) -> Item {
        let o = Occurrence {
            calendar: "d_cal".into(),
            occurrence: CalendarOccurrence::new("e1", "e1", 0, 3_600_000)
                .title("Canary".to_owned())
                .place("Clinic".to_owned())
                .tags(vec!["x".into()])
                .private(private),
            people: vec!["u_ben".into()],
            marks: Marks {
                icon: Some("🦷".into()),
                star: true,
                lists: vec!["d_shop".into(), "d_secret".into()],
            },
            created_by: None,
            place_zone: None,
            place_point: None,
            end_zone: None,
        };
        item_of(&o, &Arc::new(sharing), None, false)
    }

    fn me(p: &str) -> Viewer {
        Viewer {
            person: Some(p.into()),
            groups: vec!["g_family".into()],
            lists: Vec::new(),
        }
    }

    #[test]
    fn levels_cut_per_item_and_surface() {
        let mut s = Sharing::home();
        s.owner = Owner::Person("u_amy".into());
        s.levels = Levels {
            others: Level::Busy,
            people: vec![("u_ben".into(), Level::Full)],
            groups: vec![("g_family".into(), Level::Titles)],
        };
        let i = item(s.clone(), false);
        // The owner sees it whole.
        assert_eq!(seen(&me("u_amy"), Surface::App, &i).unwrap().detail, Detail::Full);
        // A person's own level wins over their group's.
        assert_eq!(seen(&me("u_ben"), Surface::App, &i).unwrap().detail, Detail::Full);
        let carl = seen(&me("u_carl"), Surface::App, &i).unwrap();
        assert_eq!(carl.detail, Detail::Titles);
        assert!(carl.people.is_empty() && carl.tags.is_empty() && carl.title.is_some());
        let dan = Viewer {
            person: Some("u_dan".into()),
            groups: Vec::new(),
            lists: Vec::new(),
        };
        let d = seen(&dan, Surface::App, &i).unwrap();
        assert_eq!(d.detail, Detail::Busy);
        assert!(d.title.is_none() && d.place.is_none());
        // Speakers, group chats and assistants get nothing of a personal calendar.
        assert!(seen(&me("u_ben"), Surface::Speaker, &i).is_none());
        assert!(seen(&me("u_ben"), Surface::GroupChat, &i).is_none());
        assert!(seen(&me("u_ben"), Surface::Ai, &i).is_none());
        assert!(seen(&Viewer::nobody(), Surface::Rule, &i).is_none());
        assert_eq!(log_text(&i), PRIVATE_TEXT);
        // A private event is busy for everyone but its owners.
        let p = item(s, true);
        assert_eq!(seen(&me("u_ben"), Surface::App, &p).unwrap().detail, Detail::Busy);
        assert_eq!(seen(&me("u_amy"), Surface::App, &p).unwrap().detail, Detail::Full);
        // A home calendar at full: the log has its title, unless it is private.
        let h = item(Sharing::home(), false);
        assert_eq!(log_text(&h), "Canary");
        let hp = item(Sharing::home(), true);
        assert_eq!(log_text(&hp), PRIVATE_TEXT);
        // In a home calendar a private event's people are its owners.
        assert_eq!(
            seen(&me("u_ben"), Surface::App, &hp).unwrap().detail,
            Detail::Full
        );
        assert_eq!(
            seen(&me("u_amy"), Surface::App, &hp).unwrap().detail,
            Detail::Busy
        );
        // A speaker says a home calendar at most at what the household sees,
        // and a private event to nobody, its owners included.
        let mut parents = Sharing::home();
        parents.levels = Levels {
            others: Level::Busy,
            people: vec![("u_ben".into(), Level::Full)],
            groups: Vec::new(),
        };
        let pi = item(parents, false);
        assert_eq!(
            seen(&me("u_ben"), Surface::App, &pi).unwrap().detail,
            Detail::Full
        );
        let said = seen(&me("u_ben"), Surface::Speaker, &pi).unwrap();
        assert_eq!(said.detail, Detail::Busy);
        assert!(said.title.is_none());
        assert_eq!(
            seen(&me("u_ben"), Surface::Speaker, &hp).unwrap().detail,
            Detail::Busy
        );
        assert_eq!(
            seen(&me("u_ben"), Surface::Speaker, &h).unwrap().detail,
            Detail::Full
        );
    }

    #[test]
    fn icons_stars_and_lists_follow_the_title_and_the_lists_rights() {
        let mut s = Sharing::home();
        s.owner = Owner::Person("u_amy".into());
        s.levels = Levels {
            others: Level::Busy,
            people: vec![("u_ben".into(), Level::Titles)],
            groups: Vec::new(),
        };
        let i = item(s, false);
        // Ben sees the title: the icon, the star, and the one list he may see.
        let ben = Viewer {
            person: Some("u_ben".into()),
            groups: Vec::new(),
            lists: vec!["d_shop".into()],
        };
        let b = seen(&ben, Surface::App, &i).unwrap();
        assert_eq!(b.marks.icon.as_deref(), Some("🦷"));
        assert!(b.marks.star);
        assert_eq!(b.marks.lists, vec!["d_shop".to_owned()]);
        // At busy: nothing of them.
        let dan = Viewer {
            person: Some("u_dan".into()),
            groups: Vec::new(),
            lists: vec!["d_shop".into(), "d_secret".into()],
        };
        assert_eq!(seen(&dan, Surface::App, &i).unwrap().marks, Marks::default());
        // A phone's calendar app and a feed never get them, nor the log.
        let amy = Viewer {
            person: Some("u_amy".into()),
            groups: Vec::new(),
            lists: vec!["d_shop".into(), "d_secret".into()],
        };
        assert_eq!(seen(&amy, Surface::App, &i).unwrap().marks.lists.len(), 2);
        for surface in [Surface::CalDav, Surface::Feed, Surface::Log] {
            assert!(seen(&amy, surface, &i).unwrap().marks.is_empty());
        }
    }

    #[test]
    fn rights_like_a_presence_source() {
        let mut s = Sharing::home();
        assert_eq!(s.right(Some("u_x"), &[], Right::Control), Right::Control);
        s.levels.people.push(("u_x".into(), Level::Hidden));
        assert_eq!(s.right(Some("u_x"), &[], Right::Administer), Right::None);
        s.owner = Owner::Person("u_amy".into());
        s.levels = Levels::all(Level::Busy);
        assert_eq!(s.right(Some("u_amy"), &[], Right::None), Right::Configure);
        // An administrator sees it as anyone else does.
        assert_eq!(s.right(Some("u_admin"), &[], Right::Administer), Right::See);
        s.levels.others = Level::Hidden;
        assert_eq!(s.right(Some("u_admin"), &[], Right::Administer), Right::None);
        s.levels.groups.push(("g_kids".into(), Level::Full));
        s.grants.groups.push("g_kids".into());
        assert_eq!(
            s.right(Some("u_ben"), &["g_kids".into()], Right::None),
            Right::Control
        );
    }

    #[test]
    fn the_index_keeps_its_caps() {
        let mut h = HomeHorizon {
            from: 0,
            to: 100 * DAY,
            ..HomeHorizon::default()
        };
        let occ = |cal: &str, n: usize| Occurrence {
            calendar: cal.into(),
            occurrence: CalendarOccurrence::new(
                format!("e{n}"),
                format!("e{n}"),
                n as i64 * 1000,
                n as i64 * 1000 + 10,
            ),
            people: Vec::new(),
            marks: Marks::default(),
            created_by: None,
            place_zone: None,
            place_point: None,
            end_zone: None,
        };
        let list: Vec<Occurrence> = (0..600).map(|n| occ("a", n)).collect();
        assert_eq!(h.set_calendar("a", list, 0), 100);
        assert_eq!(h.of_calendar("a").count(), PER_CALENDAR);
        for k in 0..10 {
            let cal = format!("c{k}");
            h.set_calendar(&cal, (0..500).map(|n| occ(&cal, n)).collect(), 0);
        }
        assert_eq!(h.len(), IN_ALL);
        assert!(h.left_out("c9") > 0);
        let f = Filter {
            calendars: vec!["a".into()],
            ..Filter::default()
        };
        assert_eq!(horizon(&h, 0, 10_000, &f).count(), 10);
        h.slide(250_000, 100 * DAY);
        assert_eq!(h.of_calendar("a").count(), 250);
    }

    fn whole(calendar: &str, c: CalendarOccurrence) -> Occurrence {
        Occurrence {
            calendar: calendar.into(),
            occurrence: c,
            people: Vec::new(),
            marks: Marks::default(),
            created_by: None,
            place_zone: None,
            place_point: None,
            end_zone: None,
        }
    }

    #[test]
    fn the_index_gives_back_each_occurrence_as_it_was_given() {
        let mut h = HomeHorizon {
            from: 0,
            to: 100 * DAY,
            ..HomeHorizon::default()
        };
        // A synced occurrence as calsync sends one.
        let plain = whole(
            "d_a",
            CalendarOccurrence::new("eabc", "eabc", 1_000, 2_000)
                .uid("c0-e1@fill".to_owned())
                .zone("UTC".to_owned())
                .title("Synced event 0-1".to_owned()),
        );
        // Everything set, an occurrence of a series with a status of its own.
        let mut c = CalendarOccurrence::new("e1~20261124T083000Z", "e1", 3_000, 4_000)
            .uid("ünïcode-uid".to_owned())
            .all_day(true)
            .zone("Europe/London".to_owned())
            .title("Zahnärztin 🦷".to_owned())
            .place("Clinic".to_owned())
            .tags(vec!["x".into(), "y".into()]);
        c.status = Some("tentative".into());
        c.busy = Some(false);
        (c.private, c.meeting, c.declined, c.repeats, c.changed) = (true, true, true, true, true);
        c.reminders = vec![10, 60];
        c.colour = Some("olive".into());
        c.copy_of = Some("orig@homesm".into());
        c.origin = Some(homesm_base::Cause::new(homesm_base::CauseBy::Rule, "r_1"));
        c.attendees = vec!["acc_1".into()];
        let full = Occurrence {
            people: vec!["u_ben".into()],
            marks: Marks {
                icon: Some("🦷".into()),
                star: true,
                lists: vec!["d_shop".into()],
            },
            created_by: Some("u_amy".into()),
            place_zone: Some("z_school".into()),
            place_point: homesm_ical::kept::Point::of(51.50634, -0.16229),
            end_zone: Some("America/New_York".into()),
            ..whole("d_b", c)
        };
        // An id that does not start with its event's, no uid, an empty
        // title, busy said, and a status the core does not name.
        let mut odd = CalendarOccurrence::new("x-9", "e-9", 5_000, 5_000).title(String::new());
        odd.busy = Some(true);
        odd.status = Some("needs-action".into());
        let odd = whole("d_a", odd);
        // Ids too long for a slot's lengths.
        let long = "l".repeat(70_000);
        let mut l =
            CalendarOccurrence::new(format!("{long}~1"), long.clone(), 6_000, 7_000).title("Long".to_owned());
        l.uid = Some(long.clone());
        let long = whole("d_a", l);
        let all = vec![plain.clone(), odd.clone(), long.clone()];
        h.set_calendar("d_a", all, 0);
        h.set_calendar("d_b", vec![full.clone()], 0);
        let back: Vec<Occurrence> = h.of_calendar("d_a").collect();
        assert_eq!(back, vec![plain.clone(), odd, long]);
        assert_eq!(h.of_calendar("d_b").collect::<Vec<_>>(), vec![full.clone()]);
        assert_eq!(h.first_of_event("d_b", "e1"), Some(full));
        assert_eq!(
            h.first_of_event("d_a", "e-9").map(|o| o.occurrence.occurrence),
            Some("x-9".into())
        );
        // A filter reads what it needs without the occurrence made whole.
        let f = Filter {
            tags: vec!["y".into()],
            status: vec!["tentative".into()],
            busy: Some(false),
            all_day: Some(true),
            people: vec!["u_ben".into()],
            copies: true,
            ..Filter::default()
        };
        assert_eq!(horizon(&h, 0, 10_000, &f).count(), 1);
        assert_eq!(horizon(&h, 0, 10_000, &Filter::default()).count(), 3);
        // Only those with a reminder of their own, for the reminders' planner.
        let reminding = |copies| Filter {
            reminders: true,
            copies,
            ..Filter::default()
        };
        assert_eq!(horizon(&h, 0, 10_000, &reminding(false)).count(), 0);
        assert_eq!(
            horizon(&h, 0, 10_000, &reminding(true))
                .map(|o| o.occurrence.occurrence)
                .collect::<Vec<_>>(),
            vec!["e1~20261124T083000Z".to_owned()]
        );
        // Removed by event, and by id.
        h.change("d_a", Vec::new(), &["x-9".into()]);
        h.remove_event("d_a", "eabc");
        assert_eq!(h.count_of("d_a"), 1);
    }

    #[test]
    fn the_index_holds_an_occurrence_small() {
        // A slot, its texts aside: what the SMHUB's budget (A91, 0.8 MiB for
        // 3,000 occurrences) is measured against.
        assert!(
            std::mem::size_of::<Slot>() <= 72,
            "{}",
            std::mem::size_of::<Slot>()
        );
        let mut h = HomeHorizon {
            from: 0,
            to: 100 * DAY,
            ..HomeHorizon::default()
        };
        let occ = |cal: &str, n: i64| Occurrence {
            created_by: Some("u_amy".into()),
            ..whole(
                cal,
                CalendarOccurrence::new(format!("e{n}"), format!("e{n}"), n * 1000, n * 1000 + 10)
                    .uid(format!("e{n}@fill"))
                    .zone("Europe/London".to_owned())
                    .title(format!("Event {n}")),
            )
        };
        h.set_calendar("d_a", (0..200).map(|n| occ("d_a", n)).collect(), 0);
        h.set_calendar("d_b", (0..200).map(|n| occ("d_b", n)).collect(), 0);
        // A calendar's id and a context are held once, whatever holds them,
        // and a kept event's creator is no reason for more.
        assert_eq!((h.shared.texts.len(), h.shared.contexts.len()), (2, 1));
        assert!(h.occurrences.iter().all(|o| o.more.is_none()));
        // Room for what it holds, not twice that.
        assert!(h.occurrences.capacity() <= 400 + 400 / 4 + 16);
        h.remove_calendar("d_a");
        assert_eq!((h.shared.texts.len(), h.shared.contexts.len()), (1, 1));
        assert!(h.occurrences.capacity() <= 200 + 200 / 4 + 16);
    }
}
