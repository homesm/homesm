//! Rules, routines, scenes and recipes (`docs/contracts/rules.md`): the
//! documents, their check, and the engine that runs them.
//!
//! The crate does no I/O and has no async. The core drives the [`Engine`]
//! with inputs (a value changed, an event, a person arrived, a command's
//! outcome, the time) and carries out what it asks for ([`Output`]). What the
//! engine needs to know about the home it asks through [`Home`], which the
//! core implements over its live model. Time is always passed in, so tests
//! move it forward instead of waiting.

use std::collections::BTreeMap;

use homesm_base::{Data, Quality};
use serde::{Deserialize, Serialize};

pub mod calendar;
pub mod check;
pub mod doc;
pub mod engine;
mod eval;
mod fold;
pub mod formula;
pub mod quiet;
mod recipe;
pub mod share;
mod timing;
mod value;

pub use calendar::{CalInfo, CalItem, DayType, FiredMark, ListText, Marks, Reader, StoreChange, StoreMoment};
pub use doc::{Document, Stat};
pub use doc::{PresenceChange, PresenceSet};
pub use engine::PRETEND_HOME_MODE;
pub use engine::{
    Answerer, CONFIRM_MS, Engine, EntryState, Heard, Limits, MESSAGE_LATE_MS, MarkKind, MessageIn,
    MessageKey, MessageMention, MessagePart, MessageReplyTo, MessageValue, NotStarted, NotifyAction, Output,
    PACE_CONVERSATION, PACE_EVERYONE, PACE_HOME, PACE_RULE, PACE_STARTS, PERSON_CAUSE_MARK, PartWords,
    PresenceInput, Pretend, PretendStep, RunPerson, SAY_LIMIT_MS, STORE_BY_MS, STORE_LIMIT_MS, StepPretend,
    Stored, Taken, Trace, TraceCondition, TraceStep, TraceTrigger, Watched, cause_has_person, lost_cause,
    run_of_cause,
};
pub use engine::{
    BestOf, NEXT_MAX_HOURS, NEXT_MAX_MOMENTS, NextKind, NextRun, SKIP_WITHIN_MS, SKIPS_PER_HOME,
    SKIPS_PER_RULE, Skip, SkipRefused,
};
pub use fold::{FOLD_LIMIT, fold, words_match};
pub use formula::{Formula, Gives, check_formula};
pub use quiet::QuietHours;
pub use recipe::instantiate;
pub use timing::sun_state;

/// One thing wrong with a document, at a place in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// A JSON Pointer into the document: `/then/2/args/level`.
    pub at: String,
    pub code: ProblemCode,
    /// English, for logs and as a fallback; the UI shows its own text for the code.
    pub message: String,
}

impl Problem {
    pub fn new(at: impl Into<String>, code: ProblemCode, message: impl Into<String>) -> Self {
        Problem {
            at: at.into(),
            code,
            message: message.into(),
        }
    }
}

/// The kinds of problem, as the API's `Problems` schema names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    /// The document does not have the shape of `rule.schema.json`.
    Shape,
    /// It names a device, part, place, person, routine, scene, capability,
    /// value, kind, variable or trigger that does not exist.
    UnknownId,
    /// Two things of different types are combined or compared.
    WrongType,
    /// Two numbers whose units measure different quantities, or an unknown unit.
    WrongUnit,
    /// A command the target does not have.
    UnknownCommand,
    /// A required argument or parameter is missing.
    MissingArgument,
    /// A value outside the range the catalogue or the device allows.
    OutOfRange,
    /// A limit of `rules.md` is exceeded.
    Limit,
    /// A recipe's blank is still in a rule.
    BlankLeft,
    /// Routines that run each other.
    Cycle,
    /// It uses chat while chat is off: Rule health shows it, and the
    /// document does not stop running for it ([`ProblemCode::breaks`]).
    ChatOff,
    /// It names a conversation the home is not a member of; Rule health
    /// shows it until a member saves it again, and the document does not
    /// stop running for it.
    NotMember,
    /// It carries a person's words where the conversation they came from
    /// does not allow it.
    WordsStay,
    /// A rule with a step on a lock, a door or the alarm panel reads a
    /// calendar no administrator marked trusted.
    UntrustedCalendar,
    /// A step would send what a calendar holds to someone who may not see
    /// it.
    CalendarText,
    /// A step would send a list's items to someone who may not see that
    /// list.
    ListText,
}

impl ProblemCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ProblemCode::Shape => "shape",
            ProblemCode::UnknownId => "unknown_id",
            ProblemCode::WrongType => "wrong_type",
            ProblemCode::WrongUnit => "wrong_unit",
            ProblemCode::UnknownCommand => "unknown_command",
            ProblemCode::MissingArgument => "missing_argument",
            ProblemCode::OutOfRange => "out_of_range",
            ProblemCode::Limit => "limit",
            ProblemCode::BlankLeft => "blank_left",
            ProblemCode::Cycle => "cycle",
            ProblemCode::ChatOff => "chat_off",
            ProblemCode::NotMember => "not_member",
            ProblemCode::WordsStay => "words_stay",
            ProblemCode::UntrustedCalendar => "untrusted_calendar",
            ProblemCode::CalendarText => "calendar_text",
            ProblemCode::ListText => "list_text",
        }
    }

    /// Whether a document with this problem no longer checks and does not
    /// run (`broken`). Chat being off and a conversation the home is not in
    /// do not break it: Rule health shows them, its `message` triggers hear
    /// nothing there and its `send_message` ends `chat_off` or `not_member`
    /// (docs/contracts/rules.md, "Rule health").
    pub fn breaks(self) -> bool {
        !matches!(self, ProblemCode::ChatOff | ProblemCode::NotMember)
    }
}

/// Whether any of the problems breaks the document ([`ProblemCode::breaks`]).
pub fn breaks(problems: &[Problem]) -> bool {
    problems.iter().any(|p| p.code.breaks())
}

/// The one written form of a person's words, `‹message, 27 characters›`
/// (docs/contracts/rules.md, "Saved nowhere"), for what the core writes
/// itself: the activity log's arguments of a command that hold words.
pub fn words_placeholder(chars: usize) -> String {
    value::placeholder(chars)
}

/// The four documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Rule,
    Routine,
    Scene,
    Recipe,
}

impl DocKind {
    /// The document's `type`: `rule`.
    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Rule => "rule",
            DocKind::Routine => "routine",
            DocKind::Scene => "scene",
            DocKind::Recipe => "recipe",
        }
    }
    /// The API's path segment: `rules`.
    pub fn plural(self) -> &'static str {
        match self {
            DocKind::Rule => "rules",
            DocKind::Routine => "routines",
            DocKind::Scene => "scenes",
            DocKind::Recipe => "recipes",
        }
    }
    /// Reads `rule` or `rules`.
    pub fn parse(s: &str) -> Option<DocKind> {
        Some(match s {
            "rule" | "rules" => DocKind::Rule,
            "routine" | "routines" => DocKind::Routine,
            "scene" | "scenes" => DocKind::Scene,
            "recipe" | "recipes" => DocKind::Recipe,
            _ => return None,
        })
    }
}

/// A device as the engine sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// The declared kind of the device (`light`); a part may declare its own.
    pub kind: String,
    /// The place the device is in.
    pub place: Option<String>,
    pub parts: Vec<PartInfo>,
    pub online: bool,
    /// Its firmware is too old for its module: it is not used until it is
    /// updated, and a group of a place leaves it out.
    pub firmware_too_old: bool,
}

impl DeviceInfo {
    pub fn part(&self, id: &str) -> Option<&PartInfo> {
        self.parts.iter().find(|p| p.id == id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartInfo {
    pub id: String,
    /// The part's own kind; the device's when `None`.
    pub kind: Option<String>,
    pub capabilities: Vec<PartCap>,
}

impl PartInfo {
    pub fn capability(&self, id: &str) -> Option<&PartCap> {
        self.capabilities.iter().find(|c| c.capability == id)
    }
}

/// A capability of a part: which of its values the part reports, its
/// features, and its own limits inside the catalogue's.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PartCap {
    pub capability: String,
    /// Every value the part has (optional values it does not report are absent).
    pub values: Vec<String>,
    pub features: Vec<String>,
    /// Per value or argument id: the part's own range or options
    /// (`kelvin`: 2200–4000; `effect`: the effects a WLED strip has).
    pub limits: BTreeMap<String, ValueLimits>,
}

/// A part's own range or options for a value or an argument.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ValueLimits {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaceInfo {
    pub id: String,
    pub name: String,
    /// `home`, `floor`, `room` or `zone`.
    pub kind: String,
    pub parent: Option<String>,
}

/// A value as the home model holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    pub data: Data,
    pub quality: Quality,
    /// When it was last observed.
    pub at: i64,
    /// When it last changed.
    pub since: i64,
}

/// A person's role in presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Lives here: counts for the first, the last, everyone and nobody.
    #[default]
    Resident,
    /// Visits: followed, never counted with the residents.
    Visitor,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PersonInfo {
    pub id: String,
    pub name: String,
    /// At home; `None` when not known or not followed.
    pub home: Option<bool>,
    /// Asleep, only while home.
    pub asleep: bool,
    pub role: Role,
    /// Whether the person's presence is followed (their tracking is on).
    pub tracked: bool,
    /// Whether the person signs in, and so can confirm on a notification.
    pub signs_in: bool,
    /// The zone the person is in while not home (`z_…`), from where their
    /// phone, tracker or car is; `None` when in none or not known.
    pub zone: Option<String>,
}

impl PersonInfo {
    /// A resident whose presence is followed and known.
    pub fn counts(&self) -> bool {
        self.tracked && self.role == Role::Resident && self.home.is_some()
    }
}

/// Who of the residents is home, as the household.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Occupancy {
    /// A resident is home, or the home is still being confirmed empty.
    SomeoneHome,
    /// A resident is home, and every resident at home is asleep.
    EveryoneAsleep,
    #[default]
    NobodyHome,
}

impl Occupancy {
    pub fn as_str(self) -> &'static str {
        match self {
            Occupancy::SomeoneHome => "someone_home",
            Occupancy::EveryoneAsleep => "everyone_asleep",
            Occupancy::NobodyHome => "nobody_home",
        }
    }
}

/// The home's mode (docs/contracts/api.md, "The home's mode"): one of four,
/// fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeMode {
    #[default]
    Home,
    Away,
    Night,
    Holiday,
}

impl HomeMode {
    /// The four, in their order.
    pub const ALL: [HomeMode; 4] = [HomeMode::Home, HomeMode::Away, HomeMode::Night, HomeMode::Holiday];
    pub fn as_str(self) -> &'static str {
        match self {
            HomeMode::Home => "home",
            HomeMode::Away => "away",
            HomeMode::Night => "night",
            HomeMode::Holiday => "holiday",
        }
    }
    pub fn parse(s: &str) -> Option<HomeMode> {
        HomeMode::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// The household, worked out from the residents whose presence is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Household {
    pub occupancy: Occupancy,
    pub residents_home: u32,
    pub residents_known: u32,
    pub visitors_home: u32,
    pub on_holiday: bool,
    /// The home's mode now.
    pub home_mode: HomeMode,
}

impl Household {
    /// The mode a home works out by itself from its household with every
    /// source on, without quiet hours: Holiday, Away while nobody known is
    /// home, Night while everyone at home is asleep, else Home. The core
    /// answers its own ([`Home::household`]).
    pub fn own_mode(&self) -> HomeMode {
        if self.on_holiday {
            HomeMode::Holiday
        } else if self.residents_known > 0 && self.occupancy == Occupancy::NobodyHome {
            HomeMode::Away
        } else if self.occupancy == Occupancy::EveryoneAsleep {
            HomeMode::Night
        } else {
            HomeMode::Home
        }
    }
}

/// The household from the people alone: no confirmation that the home is
/// empty, no holiday. The core answers its own (`Home::household`).
pub fn household_of<H: Home + ?Sized>(home: &H) -> Household {
    let mut h = Household::default();
    let mut asleep = 0;
    for id in home.person_ids() {
        let Some(p) = home.person(&id) else { continue };
        if !p.tracked {
            continue;
        }
        match p.role {
            Role::Resident if p.home.is_some() => {
                h.residents_known += 1;
                if p.home == Some(true) {
                    h.residents_home += 1;
                    asleep += p.asleep as u32;
                }
            }
            Role::Visitor if p.home == Some(true) => h.visitors_home += 1,
            _ => {}
        }
    }
    h.occupancy = if h.residents_home == 0 {
        Occupancy::NobodyHome
    } else if asleep == h.residents_home {
        Occupancy::EveryoneAsleep
    } else {
        Occupancy::SomeoneHome
    };
    h.home_mode = h.own_mode();
    h
}

/// What the home hears in a conversation of chat it is a member of
/// (docs/contracts/api.md, "Chat kept in HomeSM").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeHears {
    /// Messages with @Home and replies to the home's messages.
    #[default]
    Mentions,
    /// Everything written there.
    Everything,
}

/// A conversation of chat the home is a member of, as rules need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationInfo {
    /// `home` for Family, else its `cv_` id: as a rule names it.
    pub id: String,
    /// Its name, for the check's messages.
    pub name: String,
    pub hears: HomeHears,
    /// "Automations may pass on what is written here".
    pub pass_on: bool,
    /// Its members now, the home left out, each once: at most the home's
    /// people. The engine works out from them whose answer to a
    /// `send_message` counts, `nobody`, and whether what a calendar gave the
    /// run may go in (rules.md, "Levels"); no expression reads them.
    pub members: Vec<String>,
}

/// A group of people (`g_…`) as rules need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeopleGroup {
    pub id: String,
    pub name: String,
    /// Its people now, the groups inside it included, each once: at most
    /// the home's people.
    pub people: Vec<String>,
}

/// What the `system` trigger names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemEvent {
    Started,
    ModuleFailed(String),
    ModuleRecovered(String),
    DeviceUnavailable(String),
    DeviceAvailable(String),
    /// The device left its network: it announced leaving, or was told to.
    DeviceLeft(String),
}

/// What the engine may ask about the home. The core implements it over its
/// live model. Every call is cheap and answers from memory.
pub trait Home {
    fn device(&self, id: &str) -> Option<DeviceInfo>;
    fn device_ids(&self) -> Vec<String>;
    fn place(&self, id: &str) -> Option<PlaceInfo>;
    /// `inner` is `outer` or lies below it.
    fn place_contains(&self, outer: &str, inner: &str) -> bool;
    fn value(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<Current>;
    /// The cause of a value's last change, as the command that led to it
    /// carried it: a `for` that counts again after a restart keeps it, so
    /// that the rule it starts finds the person behind the run that made the
    /// change, or judges as from a person with no right when that run can
    /// no longer be found. `None` when not known.
    fn value_cause(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
    ) -> Option<homesm_base::Cause> {
        let _ = (device, part, capability, value);
        None
    }
    /// A figure over recorded history from `from` to `to`, in the value's unit.
    #[allow(clippy::too_many_arguments)]
    fn history(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        stat: Stat,
        from: i64,
        to: i64,
    ) -> Option<f64>;
    fn person(&self, id: &str) -> Option<PersonInfo>;
    fn person_ids(&self) -> Vec<String>;
    /// A zone of the home for people (`z_…`): its name.
    fn zone(&self, id: &str) -> Option<String> {
        let _ = id;
        None
    }
    /// The household now.
    fn household(&self) -> Household {
        household_of(self)
    }
    fn time_zone(&self) -> homesm_base::tz::TimeZone;
    /// Latitude and longitude in degrees, east positive.
    fn location(&self) -> Option<(f64, f64)>;
    /// Whether what a device reports comes from the internet (a weather
    /// service), so that a rule using it needs the internet.
    fn needs_internet(&self, device: &str) -> bool {
        let _ = device;
        false
    }
    /// The linked home a device is shown from (a device of another home,
    /// docs/modules/homes.md): the link's id.
    fn other_home(&self, device: &str) -> Option<String> {
        let _ = device;
        None
    }
    /// Whether a linked home can be reached now, and its name.
    fn other_home_state(&self, link: &str) -> Option<(bool, String)> {
        let _ = link;
        None
    }
    /// The home's quiet hours, while they are switched on.
    fn quiet_hours(&self) -> Option<QuietHours> {
        None
    }
    /// Whether chat is on in this home.
    fn chat_on(&self) -> bool {
        false
    }
    /// A conversation of chat the home is a member of: `home` for Family,
    /// else a `cv_` id. `None` while chat is off, and for a conversation the
    /// home is not in or that does not exist.
    fn conversation(&self, id: &str) -> Option<ConversationInfo> {
        let _ = id;
        None
    }
    /// A group of people of the home (`g_…`) and its people now.
    fn people_group(&self, id: &str) -> Option<PeopleGroup> {
        let _ = id;
        None
    }
    /// Whether the person who last saved the document is a member of the
    /// conversation (`home` or a `cv_` id) now (docs/contracts/rules.md,
    /// "Only in conversations its saver is in"). The core answers from who
    /// last saved the document and the conversation's members. Not known is
    /// no: a `message` trigger is then ignored there, and a `send_message`
    /// ends `not_member`.
    fn saver_may(&self, kind: DocKind, id: &str, conversation: &str) -> bool {
        let _ = (kind, id, conversation);
        false
    }
    /// The occurrences of the home's calendar index that overlap `from` to
    /// `to` in `calendars` (every calendar the reader may read when empty,
    /// the home's holiday layers included), each cut to the reader's level
    /// by the core's level function, the earliest first. A reader with
    /// `trusted_only` gets trusted calendars and holiday layers alone.
    fn calendar_items(
        &self,
        reader: &calendar::Reader,
        calendars: &[String],
        from: i64,
        to: i64,
    ) -> Vec<CalItem> {
        let _ = (reader, calendars, from, to);
        Vec::new()
    }
    /// One occurrence of the index as a reader sees it.
    fn calendar_item(&self, reader: &calendar::Reader, calendar: &str, occurrence: &str) -> Option<CalItem> {
        let _ = (reader, calendar, occurrence);
        None
    }
    /// A calendar of the home (a device with `calendar`, or a holiday layer
    /// `holidays:<area>` of the home) as a reader sees it.
    fn calendar_info(&self, reader: &calendar::Reader, calendar: &str) -> Option<CalInfo> {
        let _ = (reader, calendar);
        None
    }
    /// Every calendar the reader sees at `busy` or above, the home's holiday
    /// layers included, in `GET /calendars`' order.
    fn calendars(&self, reader: &calendar::Reader) -> Vec<CalInfo> {
        let _ = reader;
        Vec::new()
    }
    /// Every type that holds on a local day (days since 1970), for the home
    /// or, with `person`, a person: their area's holidays and the kinds that
    /// count as days off, the workday helper's own days, school holidays,
    /// the home's holiday as `vacation`, and for a person their calendars
    /// marked `days_off` or `vacation` that the reader sees at `titles` or
    /// above (trusted ones alone for `trusted_only`).
    fn day_types(&self, reader: &calendar::Reader, day: i64, person: Option<&str>) -> Vec<DayType> {
        let _ = (reader, person);
        calendar::plain_day_types(day)
    }
    /// The items to do on lists of the home, as a text for a message
    /// (`list_items()`): one list's "Milk, Bread, Apples (1 kg)", several
    /// each with its name first, and the lists it read. `None` when none of
    /// them is a list of the home the reader may see: the rule's saver, or
    /// for a rule nobody saved (a reader with no person) every list of the
    /// home. An evaluation without a reader reads no list.
    fn list_items(&self, reader: Option<&calendar::Reader>, lists: &[String]) -> Option<calendar::ListText> {
        let _ = (reader, lists);
        None
    }
    /// Whether a person sees a list of the home (`see` on its device); with
    /// no person, whether everyone who lives in the home does. `None` when
    /// it is no list of the home.
    fn list_seen(&self, person: Option<&str>, list: &str) -> Option<bool> {
        let _ = (person, list);
        None
    }
}
