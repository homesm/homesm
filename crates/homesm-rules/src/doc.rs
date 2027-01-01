//! The documents of `contracts/schemas/rule.schema.json`, format 1.
//!
//! [`parse`] reads a document from JSON and reports every place where its
//! shape is wrong, with a JSON Pointer. The types serialise back to the same
//! JSON. A blank (`{ "blank": "lamps" }`) may stand where the schema allows
//! one; the check refuses it outside a recipe.

use std::collections::BTreeMap;

use homesm_base::Color;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::calendar::{DayType, Status};
use crate::{DocKind, HomeMode, Problem, ProblemCode};

mod ask_ai;
mod chat;
mod web_request;
pub use chat::{
    Conversation, MAX_ANSWER_FROM, MAX_FROM, MAX_MENTION, MAX_NOTIFY_TO, MAX_WORD_CHARS, MAX_WORDS, Mention,
    MessageTo, ReplyTo, Words, is_conversation, is_people_group,
};
pub use web_request::METHODS;

/// The format this core reads and writes.
pub const FORMAT: u64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Document {
    Rule(Rule),
    Routine(Routine),
    Scene(Scene),
    Recipe(Recipe),
}

impl Document {
    pub fn kind(&self) -> DocKind {
        match self {
            Document::Rule(_) => DocKind::Rule,
            Document::Routine(_) => DocKind::Routine,
            Document::Scene(_) => DocKind::Scene,
            Document::Recipe(_) => DocKind::Recipe,
        }
    }
    pub fn id(&self) -> &str {
        match self {
            Document::Rule(d) => &d.id,
            Document::Routine(d) => &d.id,
            Document::Scene(d) => &d.id,
            Document::Recipe(d) => &d.id,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Document::Rule(d) => &d.name,
            Document::Routine(d) => &d.name,
            Document::Scene(d) => &d.name,
            Document::Recipe(d) => &d.name,
        }
    }
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// The steps a run of this document goes through.
    pub fn steps(&self) -> &[Step] {
        match self {
            Document::Rule(r) => &r.then,
            Document::Routine(r) => &r.steps,
            _ => &[],
        }
    }
    pub fn mode(&self) -> Option<&Mode> {
        match self {
            Document::Rule(r) => r.mode.as_ref(),
            Document::Routine(r) => r.mode.as_ref(),
            _ => None,
        }
    }
    /// Where its steps start, as a JSON Pointer.
    pub fn steps_pointer(&self) -> &'static str {
        match self {
            Document::Routine(_) => "/steps",
            _ => "/then",
        }
    }
}

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        parse(&v).map_err(|problems| {
            let first = problems
                .first()
                .map(|p| format!("{}: {}", p.at, p.message))
                .unwrap_or_default();
            serde::de::Error::custom(first)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rule {
    pub format: u64,
    #[serde(rename = "type")]
    pub doc_type: DocKind,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub enabled: bool,
    /// Put away by a person: it stays off, cannot be turned on and does not
    /// run until it is taken out of the archive.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// At most one run started by its triggers in this long.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<Dur>,
    /// `ignore`: the home's quiet hours leave its commands and
    /// notifications as they are. A rule that answers safety is left so
    /// without it ([`Rule::ignores_quiet_hours`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<QuietHoursRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<Variable>>,
    pub when: Vec<Trigger>,
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    pub condition: Option<Expr>,
    pub then: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe: Option<String>,
    /// The answers its recipe was given, to make it again when the recipe changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_answers: Option<Map<String, Value>>,
    /// A person's labels, to group documents in lists ("Kitchen", "Night").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Named, coloured boxes around steps in the Flow view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<Frame>>,
}

/// A named, coloured box around some steps, for people reading the flow;
/// runs ignore it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Frame {
    pub title: String,
    pub color: String,
    pub steps: Vec<String>,
}

/// The colours a frame may have.
pub const FRAME_COLORS: &[&str] = &["grey", "blue", "green", "yellow", "orange", "red", "purple"];

/// What a rule does with the home's quiet hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietHoursRule {
    /// Not held back by them.
    Ignore,
}

/// The capabilities a rule answers safety with when one of its triggers
/// watches them: such a rule is never held back by quiet hours.
pub const SAFETY_CAPABILITIES: [&str; 5] = ["smoke", "carbon_monoxide", "water_leak", "alarm_panel", "siren"];

impl Rule {
    /// Whether the home's quiet hours leave its commands and notifications
    /// as they are: it says so (`quiet_hours: ignore`), or one of its
    /// triggers watches smoke, carbon monoxide, a water leak, an alarm
    /// panel or a siren.
    pub fn ignores_quiet_hours(&self) -> bool {
        if self.quiet_hours == Some(QuietHoursRule::Ignore) {
            return true;
        }
        let safety = |c: &str| SAFETY_CAPABILITIES.contains(&c);
        self.when.iter().any(|t| match &t.what {
            When::ValueChanges { value, .. } => value_ref_capability(value).is_some_and(safety),
            When::Event { capability, .. } => safety(capability),
            When::BecomesTrue { expr, .. } => {
                let mut found = false;
                expr.visit(&mut |n| {
                    let cap = match n {
                        Expr::Value { value }
                        | Expr::About { of: value, .. }
                        | Expr::History { of: value, .. } => value_ref_capability(value),
                        Expr::Count { capability, .. } | Expr::Names { capability, .. } => {
                            Some(capability.as_str())
                        }
                        _ => None,
                    };
                    found |= cap.is_some_and(safety);
                });
                found
            }
            _ => false,
        })
    }
}

/// The capability a value reference reads; none for a blank.
fn value_ref_capability(v: &ValueRef) -> Option<&str> {
    match v {
        ValueRef::Ref { capability, .. } | ValueRef::Group { capability, .. } => Some(capability),
        ValueRef::Blank { .. } => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Routine {
    pub format: u64,
    #[serde(rename = "type")]
    pub doc_type: DocKind,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Vec<Variable>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<Variable>>,
    pub steps: Vec<Step>,
    /// A person's labels, to group documents in lists ("Kitchen", "Night").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Named, coloured boxes around steps in the Flow view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<Frame>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scene {
    pub format: u64,
    #[serde(rename = "type")]
    pub doc_type: DocKind,
    pub id: String,
    pub name: String,
    pub settings: Vec<Setting>,
    /// A person's labels, to group documents in lists ("Kitchen", "Night").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    pub target: Target,
    pub capability: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<BTreeMap<String, Expr>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recipe {
    pub format: u64,
    #[serde(rename = "type")]
    pub doc_type: DocKind,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub blanks: Vec<BlankDef>,
    pub rule: Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BlankDef {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub ty: BlankType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlankType {
    Part,
    Group,
    Value,
    Number,
    Duration,
    TimeOfDay,
    Person,
    Option,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Mode {
    pub kind: ModeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeKind {
    Ignore,
    Restart,
    Queue,
    Parallel,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Variable {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: VarType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial: Option<Expr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VarType {
    Boolean,
    Number,
    Integer,
    Text,
    Enum,
    Instant,
    Duration,
    TimeOfDay,
    Color,
    Person,
    List,
}

/// A value of a device part's capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ValueRef {
    Ref {
        device: String,
        part: String,
        capability: String,
        value: String,
    },
    /// The value on every part of a kind in a place, each on its own: only a
    /// `value_changes` trigger watches one ("any window in the house opens").
    Group {
        place: String,
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        include_inner_places: Option<bool>,
        capability: String,
        value: String,
    },
    Blank {
        blank: String,
    },
}

/// Whom a command or a wait is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Target {
    Part {
        device: String,
        part: String,
    },
    Group {
        place: String,
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        include_inner_places: Option<bool>,
    },
    /// The device part whose value or event started the run.
    Trigger {
        trigger: TriggerPart,
    },
    Blank {
        blank: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerPart {
    Part,
}

/// A duration written as ISO 8601 text, or a blank in a recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Dur {
    Iso(String),
    Blank { blank: String },
}

impl Dur {
    /// Milliseconds; `None` for a blank.
    pub fn ms(&self) -> Option<i64> {
        match self {
            Dur::Iso(s) => homesm_base::time::parse_duration(s),
            Dur::Blank { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trigger {
    pub id: String,
    #[serde(flatten)]
    pub what: When,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    ValueChanges {
        value: ValueRef,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<Box<Expr>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to: Option<Box<Expr>>,
        #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
        hold: Option<Dur>,
    },
    BecomesTrue {
        expr: Expr,
        #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
        hold: Option<Dur>,
    },
    Event {
        target: Target,
        capability: String,
        event: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<BTreeMap<String, Expr>>,
    },
    Time {
        at: TimeAt,
        #[serde(skip_serializing_if = "Option::is_none")]
        days: Option<Vec<DayPick>>,
    },
    Sun {
        event: SunEvent,
        #[serde(skip_serializing_if = "Option::is_none")]
        offset: Option<String>,
    },
    Presence {
        who: Who,
        #[serde(skip_serializing_if = "Option::is_none")]
        which: Option<Which>,
        change: PresenceChange,
        place: String,
    },
    System {
        event: SystemKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        module: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
    Webhook {
        webhook: String,
    },
    /// The best hours of a forecast: of a device's parts `now`, `hour_1`, …
    /// (each with a `starts` instant), the `hours` with the lowest or highest
    /// value in a stretch of the day that ends at `until` (and starts at
    /// `from`, or a day before). Fires at the start of each chosen hour, or of
    /// the chosen hours `in_a_row` once.
    BestHours {
        device: String,
        capability: String,
        value: String,
        pick: Pick,
        hours: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        in_a_row: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        until: String,
    },
    /// The home's mode changes: from a mode, to a mode, or either.
    HomeMode {
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<HomeMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        to: Option<HomeMode>,
    },
    /// Someone wrote a message in chat that the home hears (`chat.rs`).
    Message {
        #[serde(rename = "in")]
        in_: Conversation,
        /// People and groups of people; any member when left out.
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        words: Option<Words>,
        #[serde(skip_serializing_if = "Option::is_none")]
        with_picture: Option<bool>,
    },
    /// A calendar event (rules.md, "Calendars in rules").
    Calendar(Box<CalendarTrigger>),
}

/// A day a `time` trigger fires on: a day of the week, or a day type that
/// holds for the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DayPick {
    Week(Weekday),
    Type(DayType),
}

/// A `calendar` trigger: its moment, its filters and its catch-up.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct CalendarTrigger {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendars: Option<Vec<String>>,
    pub moment: Moment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<Edge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<DayType>,
    /// The events an action is attached to, by their iCalendar UID: only
    /// they fire it, and its steps on devices run with the rights of the
    /// person who saved the rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_day: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<Status>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub words: Option<TitleWords>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<Skip>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catch_up: Option<CatchUp>,
}

impl CalendarTrigger {
    /// A moment of an event: the calendar's `main` part fires it.
    pub fn of_event(&self) -> bool {
        matches!(
            self.moment,
            Moment::Starts
                | Moment::Ends
                | Moment::Day
                | Moment::Reminder
                | Moment::Added
                | Moment::Changed
                | Moment::Removed
        )
    }
    /// A moment planned as a timer, not a change of a store.
    pub fn timed(&self) -> bool {
        !matches!(self.moment, Moment::Added | Moment::Changed | Moment::Removed)
    }
    /// How long after its moment a moment that passed while the core was
    /// stopped still runs; none: it is skipped.
    pub fn catch_up_ms(&self) -> Option<i64> {
        match &self.catch_up {
            None => Some(crate::calendar::DEFAULT_CATCH_UP_MS),
            Some(c) if c.policy == CatchUpPolicy::Skip => None,
            Some(c) => Some(
                c.within
                    .as_deref()
                    .and_then(homesm_base::time::parse_duration)
                    .unwrap_or(crate::calendar::DEFAULT_CATCH_UP_MS),
            ),
        }
    }
}

/// When a `calendar` trigger fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    #[default]
    Starts,
    Ends,
    Day,
    Reminder,
    Added,
    Changed,
    Removed,
    Busy,
    Free,
    DayType,
}

impl Moment {
    pub fn as_str(self) -> &'static str {
        match self {
            Moment::Starts => "starts",
            Moment::Ends => "ends",
            Moment::Day => "day",
            Moment::Reminder => "reminder",
            Moment::Added => "added",
            Moment::Changed => "changed",
            Moment::Removed => "removed",
            Moment::Busy => "busy",
            Moment::Free => "free",
            Moment::DayType => "day_type",
        }
    }
}

/// The start or the end of an event, for a `day` moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    #[default]
    Starts,
    Ends,
}

/// Words in a title: any, all or none of them, in any case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TitleWords {
    #[serde(rename = "match")]
    pub matching: WordsMatch,
    pub words: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordsMatch {
    Any,
    All,
    None,
}

/// The events rules made that a trigger leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    #[default]
    ThisRule,
    AnyRule,
    None,
}

/// What happens to a moment that passed while the core was stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatchUp {
    pub policy: CatchUpPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatchUpPolicy {
    Skip,
    Late,
}

/// Which end of a forecast `best_hours` picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    Lowest,
    Highest,
}

/// When a `time` trigger fires: at a time of day written in the rule, or
/// at the one a value of the home holds (a time of day: on the days, at
/// that time; an instant: once, at it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TimeAt {
    Fixed(String),
    Value(ValueRef),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    /// 0 = Sunday … 6 = Saturday, as `homesm_base::time::weekday`.
    pub fn number(self) -> u32 {
        match self {
            Weekday::Sun => 0,
            Weekday::Mon => 1,
            Weekday::Tue => 2,
            Weekday::Wed => 3,
            Weekday::Thu => 4,
            Weekday::Fri => 5,
            Weekday::Sat => 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SunEvent {
    Sunrise,
    Sunset,
    Dawn,
    Dusk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Who {
    All(WhoAll),
    People(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhoAll {
    /// The people who live here (residents).
    Anyone,
    /// The last of the residents.
    Everyone,
    /// The people who visit.
    Visitors,
}

/// Which of the people a presence trigger names fires it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    Each,
    First,
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceChange {
    Arrives,
    Leaves,
    FallsAsleep,
    WakesUp,
}

impl PresenceChange {
    pub fn as_str(self) -> &'static str {
        match self {
            PresenceChange::Arrives => "arrives",
            PresenceChange::Leaves => "leaves",
            PresenceChange::FallsAsleep => "falls_asleep",
            PresenceChange::WakesUp => "wakes_up",
        }
    }
}

/// What a `presence` step sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceSet {
    Home,
    Away,
    Asleep,
    Awake,
}

impl PresenceSet {
    pub fn as_str(self) -> &'static str {
        match self {
            PresenceSet::Home => "home",
            PresenceSet::Away => "away",
            PresenceSet::Asleep => "asleep",
            PresenceSet::Awake => "awake",
        }
    }
}

/// The step `presence`'s `person` for every resident at home.
pub const EVERYONE_HOME: &str = "everyone_home";

/// The players one `say` step names, at most (each a part or a group).
pub const MAX_SAY_TARGETS: usize = 8;
/// What a `say` step says, at most, in characters once its values are in.
pub const MAX_SAY_TEXT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemKind {
    Started,
    ModuleFailed,
    ModuleRecovered,
    DeviceUnavailable,
    DeviceAvailable,
    DeviceLeft,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<OnFailure>,
    /// A person's note on the step; it changes nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(flatten)]
    pub what: Do,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    Stop,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnTimeout {
    Continue,
    Stop,
}

/// What a `parallel` step does with the paths still running when the run
/// goes on: `finish` (the default) lets them run to their end in the
/// background, `stop` stops them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Others {
    Finish,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Do {
    Command {
        target: Target,
        capability: String,
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<BTreeMap<String, Expr>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait_for_outcome: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<Dur>,
        /// Sends it again when it does not succeed.
        #[serde(skip_serializing_if = "Option::is_none")]
        retry: Option<Retry>,
        /// The steps run when it still does not succeed, before `on_failure` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<Vec<Step>>,
    },
    Delay {
        #[serde(rename = "for")]
        dur: Expr,
    },
    WaitUntil {
        expr: Expr,
        #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
        hold: Option<Dur>,
        timeout: Dur,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_timeout: Option<OnTimeout>,
        /// The steps run when the limit runs out, before `on_timeout` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        timed_out: Option<Vec<Step>>,
        /// Steps run beside the wait once it has waited a while; it keeps waiting.
        #[serde(skip_serializing_if = "Option::is_none")]
        reminder: Option<Reminder>,
    },
    WaitFor {
        trigger: Box<Trigger>,
        timeout: Dur,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_timeout: Option<OnTimeout>,
        /// The steps run when the limit runs out, before `on_timeout` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        timed_out: Option<Vec<Step>>,
        /// Steps run beside the wait once it has waited a while; it keeps waiting.
        #[serde(skip_serializing_if = "Option::is_none")]
        reminder: Option<Reminder>,
    },
    If {
        branches: Vec<Branch>,
        #[serde(rename = "else", skip_serializing_if = "Option::is_none")]
        otherwise: Option<Vec<Step>>,
    },
    Repeat {
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<Box<Expr>>,
        #[serde(rename = "while", skip_serializing_if = "Option::is_none")]
        while_: Option<Box<Expr>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        until: Option<Box<Expr>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        for_each: Option<Box<ForEach>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
        /// At most this long for every pass together, looked at before each pass.
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<Dur>,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_timeout: Option<OnTimeout>,
        steps: Vec<Step>,
    },
    /// Paths side by side. The run goes on once `continue_after` of them
    /// are done (every one when left out); `others` says what happens to
    /// the paths still running then.
    Parallel {
        branches: Vec<Vec<Step>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        continue_after: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        others: Option<Others>,
    },
    Set {
        variable: String,
        value: Expr,
    },
    RunRoutine {
        routine: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<BTreeMap<String, Expr>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait: Option<bool>,
    },
    ApplyScene {
        scene: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        transition: Option<String>,
    },
    Notify {
        to: Recipients,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<Vec<TextPart>>,
        message: Vec<TextPart>,
        #[serde(skip_serializing_if = "Option::is_none")]
        importance: Option<Importance>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actions: Option<Vec<ActionDef>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait: Option<Dur>,
        #[serde(skip_serializing_if = "Option::is_none")]
        answer_into: Option<String>,
        /// A still picture to go with it to the channels that attach one:
        /// from a camera part, or the part that fired.
        #[serde(skip_serializing_if = "Option::is_none")]
        picture: Option<Target>,
    },
    /// Says a text on speakers: the voice makes a clip of it, which the
    /// players play at once; it ends when they have played it.
    Say {
        text: Vec<TextPart>,
        /// The part with `speech` that speaks: a device's part, the part
        /// that fired, or a blank.
        voice: Target,
        /// One of the voice part's voices, instead of its own.
        #[serde(skip_serializing_if = "Option::is_none")]
        voice_name: Option<String>,
        /// The players: parts with `media_playback` that play addresses, or groups.
        on: Vec<Target>,
        /// The volume in percent it is said at; the one before is put back.
        #[serde(skip_serializing_if = "Option::is_none", serialize_with = "ser_opt_number")]
        volume: Option<f64>,
        /// Says it again when it does not succeed.
        #[serde(skip_serializing_if = "Option::is_none")]
        retry: Option<Retry>,
        /// The steps run when it still does not succeed, before `on_failure` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<Vec<Step>>,
    },
    Stop {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<bool>,
    },
    Snapshot {
        targets: Vec<Target>,
        capabilities: Vec<String>,
        into: String,
    },
    /// Marks a person, or every resident at home (`everyone_home`), as
    /// home, away, asleep or awake.
    Presence {
        person: String,
        set: PresenceSet,
    },
    /// Sets the home's mode, as a person does by hand: home, away or night.
    SetHomeMode {
        mode: HomeMode,
    },
    /// Turns another rule on or off; turning one off stops its runs.
    SwitchRule {
        rule: String,
        on: bool,
    },
    /// Stops the runs in progress of a rule or a routine (one of the two)
    /// and those waiting their turn; naming its own document, its other
    /// runs.
    StopRuns {
        #[serde(skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        routine: Option<String>,
    },
    Restore {
        from: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        transition: Option<Dur>,
    },
    /// Asks an AI model (a part with `language_model`) a question made of
    /// text and values, waits for its answer and puts it in a text
    /// variable (`ask_ai.rs`).
    AskAi {
        ai: Target,
        prompt: Vec<TextPart>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_words: Option<u32>,
        /// MCP servers (devices with `mcp_tools`) whose tools the model may
        /// call before it answers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tools: Vec<String>,
        into: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<Dur>,
        /// The steps run when no answer comes, before `on_failure` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<Vec<Step>>,
    },
    /// Sends a web request to a web service (a part with `web_request`):
    /// a method, the address after the service's own and a body, each text
    /// with values, plain headers; the answer's body goes into a text
    /// variable (`web_request.rs`).
    WebRequest {
        service: Target,
        method: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<Vec<TextPart>>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        headers: Vec<Header>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<Vec<TextPart>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        into: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<Dur>,
        /// The steps run when it fails, before `on_failure` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<Vec<Step>>,
    },
    /// Writes a message as the home in a conversation of chat, and may wait
    /// for an answer (`chat.rs`).
    SendMessage {
        to: MessageTo,
        text: Vec<TextPart>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mention: Option<Mention>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_to: Option<ReplyTo>,
        /// A camera's still picture, as a notification's.
        #[serde(skip_serializing_if = "Option::is_none")]
        picture: Option<Target>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actions: Option<Vec<ActionDef>>,
        /// How long to wait for the first answer.
        #[serde(skip_serializing_if = "Option::is_none")]
        wait: Option<Dur>,
        /// The button pressed: one of the step's answers.
        #[serde(skip_serializing_if = "Option::is_none")]
        answer_into: Option<String>,
        /// Who gave the answer: a person.
        #[serde(skip_serializing_if = "Option::is_none")]
        answered_by_into: Option<String>,
        /// The first reply in words: text that carries words.
        #[serde(skip_serializing_if = "Option::is_none")]
        reply_into: Option<String>,
        /// People and groups of people whose answer counts.
        #[serde(skip_serializing_if = "Option::is_none")]
        answer_from: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        quiet: Option<bool>,
        /// The steps run when it writes nothing, before `on_failure` applies.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<Vec<Step>>,
    },
}

/// A plain header of a web request: its value is text with values.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Header {
    pub name: String,
    pub value: Vec<TextPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Branch {
    pub when: Expr,
    pub then: Vec<Step>,
}

/// How often a command is sent again when it does not succeed, and after how long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Retry {
    pub times: u8,
    pub gap: Dur,
}

/// A wait's reminder: once it has waited `after`, its steps run beside it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reminder {
    pub after: Dur,
    pub steps: Vec<Step>,
}

impl Do {
    /// The lists of steps a wait or a command holds besides itself, each
    /// with its place under the step: for when a wait's limit runs out, its
    /// reminder's, and for when a command does not succeed.
    pub fn inner_lists(&self) -> Vec<(&'static [&'static str], &[Step])> {
        match self {
            Do::Command { failed: Some(e), .. }
            | Do::AskAi { failed: Some(e), .. }
            | Do::WebRequest { failed: Some(e), .. }
            | Do::SendMessage { failed: Some(e), .. }
            | Do::Say { failed: Some(e), .. } => {
                vec![(&["failed"], e.as_slice())]
            }
            Do::WaitUntil {
                timed_out, reminder, ..
            }
            | Do::WaitFor {
                timed_out, reminder, ..
            } => {
                let mut v: Vec<(&'static [&'static str], &[Step])> = Vec::new();
                if let Some(e) = timed_out {
                    v.push((&["timed_out"], e.as_slice()));
                }
                if let Some(r) = reminder {
                    v.push((&["reminder", "steps"], r.steps.as_slice()));
                }
                v
            }
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ForEach {
    pub items: Expr,
    #[serde(rename = "as")]
    pub var: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Recipients {
    All(RecipientsAll),
    People(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientsAll {
    Everyone,
    EveryoneHome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Importance {
    Low,
    Normal,
    High,
}

impl Importance {
    pub fn as_str(self) -> &'static str {
        match self {
            Importance::Low => "low",
            Importance::Normal => "normal",
            Importance::High => "high",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TextPart {
    Text { text: String },
    Expr { expr: Expr },
}

/// A button of a notification: it runs a routine, or gives an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ActionDef {
    Routine { label: String, routine: String },
    Answer { label: String, answer: String },
}

/// A typed expression tree. Each node is an object with one key that says
/// what it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Expr {
    Bool {
        bool: bool,
    },
    Number {
        #[serde(serialize_with = "ser_number")]
        number: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    Text {
        text: String,
    },
    Opt {
        option: String,
    },
    Duration {
        duration: String,
    },
    TimeOfDay {
        time_of_day: String,
    },
    Color {
        color: Color,
    },
    Person {
        person: String,
    },
    /// Where a person may be, for `person_at`: the home's place or one of
    /// its zones (`z_…`).
    Place {
        place: String,
    },
    List {
        list: Vec<Expr>,
    },
    Value {
        value: ValueRef,
    },
    About {
        about: About,
        of: ValueRef,
    },
    History {
        history: Stat,
        of: ValueRef,
        over: String,
    },
    Count {
        count: Target,
        capability: String,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        equals: Option<Box<Expr>>,
    },
    /// The names of the devices whose part in a group has the value
    /// (`equals`, or true): "Kitchen window, Bathroom window".
    Names {
        names: Target,
        capability: String,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        equals: Option<Box<Expr>>,
    },
    Var {
        var: String,
    },
    /// Calendars, for the calendar functions: devices and holiday layers,
    /// or every calendar the rule may read when empty.
    Calendars {
        calendars: Vec<String>,
    },
    Trigger {
        trigger: Fact,
    },
    Op {
        op: Op,
        args: Vec<Expr>,
    },
    Fn {
        #[serde(rename = "fn")]
        func: Func,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<Vec<Expr>>,
    },
    Blank {
        blank: String,
    },
}

/// Integral numbers are written without a fraction, so `30` stays `30`.
fn ser_number<S: Serializer>(n: &f64, s: S) -> Result<S::Ok, S::Error> {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        s.serialize_i64(*n as i64)
    } else {
        s.serialize_f64(*n)
    }
}

fn ser_opt_number<S: Serializer>(n: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match n {
        Some(n) => ser_number(n, s),
        None => s.serialize_none(),
    }
}

impl Expr {
    /// Calls `f` for this node and every node below it.
    pub fn visit<'a>(&'a self, f: &mut impl FnMut(&'a Expr)) {
        f(self);
        match self {
            Expr::List { list } => list.iter().for_each(|e| e.visit(f)),
            Expr::Count { equals: Some(e), .. } | Expr::Names { equals: Some(e), .. } => e.visit(f),
            Expr::Op { args, .. } | Expr::Fn { args: Some(args), .. } => args.iter().for_each(|e| e.visit(f)),
            _ => {}
        }
    }

    /// The arguments of an `op` or `fn` node.
    pub fn args(&self) -> &[Expr] {
        match self {
            Expr::Op { args, .. } | Expr::Fn { args: Some(args), .. } => args,
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum About {
    UnchangedFor,
    Quality,
    ObservedAt,
}

/// A figure from recorded history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stat {
    Mean,
    Min,
    Max,
    Sum,
    Change,
    /// The middle reading: half are above it, half below.
    Median,
    /// How far readings stray from their mean: the standard deviation.
    Spread,
}

impl Stat {
    /// The figure of readings in the order they were taken, or none when
    /// there are none. The same arithmetic serves rules' `history`
    /// expressions and the core's statistics helpers.
    pub fn figure(self, nums: &[f64]) -> Option<f64> {
        let (first, last) = (*nums.first()?, *nums.last()?);
        let n = nums.len() as f64;
        let mean = || nums.iter().sum::<f64>() / n;
        Some(match self {
            Stat::Mean => mean(),
            Stat::Min => nums.iter().copied().fold(f64::MAX, f64::min),
            Stat::Max => nums.iter().copied().fold(f64::MIN, f64::max),
            Stat::Sum => nums.iter().sum(),
            Stat::Change => last - first,
            Stat::Median => {
                let mut v = nums.to_vec();
                v.sort_by(f64::total_cmp);
                let mid = v.len() / 2;
                if v.len() % 2 == 1 {
                    v[mid]
                } else {
                    (v[mid - 1] + v[mid]) / 2.0
                }
            }
            Stat::Spread => {
                let m = mean();
                (nums.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / n).sqrt()
            }
        })
    }
}

/// Facts about the trigger that started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Id,
    At,
    Value,
    PreviousValue,
    Event,
    Person,
    Device,
    /// The text of the list item behind a list's event.
    Item,
    /// The words of the chat message that started the run, without the
    /// mention of the home: text that carries words.
    Text,
    /// The conversation of that message: `home` for Family, else its id.
    Conversation,
    /// The calendar event that started the run (rules.md, "Reading the home").
    EventId,
    EventOccurrence,
    EventTitle,
    EventStarts,
    EventEnds,
    EventAllDay,
    EventPlace,
    EventCalendar,
    EventCalendarId,
    EventPeople,
    EventTags,
    EventBusy,
    EventKind,
    EventOrigin,
    /// The lists the event links that the rule's saver may see.
    EventLists,
}

impl Fact {
    /// A fact of the calendar event that started the run.
    pub fn of_calendar(self) -> bool {
        matches!(
            self,
            Fact::EventId
                | Fact::EventOccurrence
                | Fact::EventTitle
                | Fact::EventStarts
                | Fact::EventEnds
                | Fact::EventAllDay
                | Fact::EventPlace
                | Fact::EventCalendar
                | Fact::EventCalendarId
                | Fact::EventPeople
                | Fact::EventTags
                | Fact::EventBusy
                | Fact::EventKind
                | Fact::EventOrigin
                | Fact::EventLists
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Between,
    And,
    Or,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Abs,
    Round,
    Clamp,
    In,
    /// Text in text (any case), or an item in a list.
    Contains,
    StartsWith,
    EndsWith,
    Lower,
    Upper,
    /// Characters of a text, items of a list.
    Length,
    /// A list's items as one text, with ", " or the text given between them.
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Func {
    Now,
    TodayAt,
    IsWeekday,
    SunIsUp,
    AnyoneHome,
    EveryoneAway,
    EveryoneHome,
    EveryoneAsleep,
    PersonHome,
    PersonAsleep,
    /// Whether a person is at a place: the home, or in one of its zones.
    PersonAt,
    PeopleHome,
    VisitorsHome,
    OnHoliday,
    InTimeRange,
    Random,
    /// While the home's quiet hours are on.
    QuietHours,
    /// The home's mode: one of the four.
    HomeMode,
    /// Calendars and day types (rules.md, "Operations and functions").
    CalendarHas,
    NextEvent,
    Events,
    Busy,
    FreeBetween,
    DayType,
    DayIs,
    IsWorkday,
    PublicHoliday,
    SchoolDay,
    /// The items to do on lists, as a text (rules.md, "Functions").
    ListItems,
}

impl Func {
    /// A function that reads calendars or day types.
    pub fn of_calendar(self) -> bool {
        matches!(
            self,
            Func::CalendarHas
                | Func::NextEvent
                | Func::Events
                | Func::Busy
                | Func::FreeBetween
                | Func::DayType
                | Func::DayIs
                | Func::IsWorkday
                | Func::PublicHoliday
                | Func::SchoolDay
        )
    }
}

// ---------------------------------------------------------------------------
// Reading

/// Reads a document, reporting every problem with its shape.
pub fn parse(v: &Value) -> Result<Document, Vec<Problem>> {
    let mut p = Ps::default();
    let doc = p.document(v, "");
    match doc {
        Some(d) if p.problems.is_empty() => Ok(d),
        _ => {
            if p.problems.is_empty() {
                p.bad("", "the document cannot be read");
            }
            Err(p.problems)
        }
    }
}

/// Reads one expression (a routine's argument given through the API).
pub fn parse_expr(v: &Value) -> Result<Expr, Vec<Problem>> {
    let mut p = Ps::default();
    let e = p.expr(v, "", 0);
    match e {
        Some(e) if p.problems.is_empty() => Ok(e),
        _ => Err(p.problems),
    }
}

/// A JSON Pointer one key further.
pub(crate) fn ptr(at: &str, key: &str) -> String {
    if key.contains(['~', '/']) {
        format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"))
    } else {
        format!("{at}/{key}")
    }
}

/// A JSON Pointer one index further.
pub(crate) fn idx(at: &str, i: usize) -> String {
    format!("{at}/{i}")
}

fn chars_between(s: &str, min: usize, max: usize) -> bool {
    let n = s.chars().count();
    (min..=max).contains(&n)
}

/// `^[a-z][a-z0-9_]{0,max-1}$` when `letter_first`, else `^[a-z0-9_]{1,max}$`.
fn lower_id(s: &str, letter_first: bool, max: usize) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && (!letter_first || b[0].is_ascii_lowercase())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

pub(crate) fn is_id(s: &str) -> bool {
    lower_id(s, true, 64)
}
pub(crate) fn is_short_id(s: &str) -> bool {
    lower_id(s, false, 32)
}
pub(crate) fn is_var(s: &str) -> bool {
    lower_id(s, true, 32)
}
fn prefixed(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix)
        .is_some_and(|rest| lower_id(rest, false, 62))
}
pub(crate) fn is_device(s: &str) -> bool {
    prefixed(s, "d_")
}
pub(crate) fn is_place(s: &str) -> bool {
    prefixed(s, "p_")
}
pub(crate) fn is_person(s: &str) -> bool {
    prefixed(s, "u_")
}
/// A zone for people on the map (`z_work`).
pub fn is_zone(s: &str) -> bool {
    prefixed(s, "z_")
}
/// Where a person may be: the home's place, or one of its zones.
pub(crate) fn is_presence_place(s: &str) -> bool {
    is_place(s) || is_zone(s)
}
pub(crate) fn is_webhook(s: &str) -> bool {
    s.strip_prefix("w_").is_some_and(|rest| {
        (16..=64).contains(&rest.len())
            && rest
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    })
}
pub(crate) fn is_capability(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("vendor.") {
        let mut it = rest.splitn(2, '.');
        let maker = it.next().unwrap_or("");
        let name = it.next().unwrap_or("");
        return lower_id(maker, false, 64) && lower_id(name, true, 64);
    }
    lower_id(s, true, 64)
}

/// An ISO 8601 duration of `common.schema.json`: days, hours, minutes and
/// seconds, a fraction only in the seconds.
pub(crate) fn is_duration(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('P') else {
        return false;
    };
    let b = rest.as_bytes();
    if b.is_empty() {
        return false;
    }
    let mut i = 0;
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i > start
    };
    if digits(&mut i) {
        if b.get(i) != Some(&b'D') {
            return false;
        }
        i += 1;
        if i == b.len() {
            return true;
        }
    }
    if b.get(i) != Some(&b'T') {
        return false;
    }
    i += 1;
    if i == b.len() {
        return false;
    }
    let mut last = 0;
    while i < b.len() {
        if !digits(&mut i) {
            return false;
        }
        let mut fraction = false;
        if b.get(i) == Some(&b'.') {
            i += 1;
            if !digits(&mut i) {
                return false;
            }
            fraction = true;
        }
        let unit = match b.get(i) {
            Some(b'H') => 1,
            Some(b'M') => 2,
            Some(b'S') => 3,
            _ => return false,
        };
        if unit <= last || (fraction && unit != 3) {
            return false;
        }
        last = unit;
        i += 1;
    }
    true
}

/// A sun trigger's offset: `-PT20M`, `PT1H30M`.
pub(crate) fn is_offset(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    s.starts_with("PT") && !s.contains('.') && is_duration(s)
}

/// A calendar trigger's offset: days, hours, minutes and seconds, `-`
/// before the moment (`-P1D`, `-PT2H`, `PT30M`).
pub(crate) fn is_day_offset(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    !s.contains('.') && is_duration(s)
}

/// Hours and minutes: `PT15M`, `PT2H`.
pub(crate) fn is_minutes(s: &str) -> bool {
    s.starts_with("PT") && !s.contains(['S', '.']) && is_duration(s)
}

/// A calendar a rule names: a device (`d_…`) or a holiday layer of the
/// home (`holidays:GB-SCT`, `holidays:US-FL:12033`).
pub fn is_calendar_id(s: &str) -> bool {
    if let Some(area) = s.strip_prefix("holidays:") {
        return (2..=40).contains(&area.len())
            && area
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'_' | b'-'));
    }
    is_device(s)
}

/// The fields a `changed` moment may name.
pub const CHANGED_FIELDS: &[&str] = &[
    "title",
    "starts",
    "ends",
    "all_day",
    "place",
    "people",
    "tags",
    "status",
    "busy",
    "notes",
    "repeat",
    "reminders",
];

/// Milliseconds of a sun offset, negative before the event.
pub(crate) fn offset_ms(s: &str) -> Option<i64> {
    match s.strip_prefix('-') {
        Some(rest) => homesm_base::time::parse_duration(rest).map(|v| -v),
        None => homesm_base::time::parse_duration(s),
    }
}

/// `HH:MM` or `HH:MM:SS`.
pub(crate) fn is_time_of_day(s: &str) -> bool {
    let b = s.as_bytes();
    let two =
        |i: usize, max_first: u8| b[i].is_ascii_digit() && b[i + 1].is_ascii_digit() && b[i] <= max_first;
    let ok_hm = b.len() >= 5 && two(0, b'2') && b[2] == b':' && two(3, b'5');
    let hour_ok = ok_hm && (b[0] < b'2' || b[1] <= b'3');
    match b.len() {
        5 => hour_ok,
        8 => hour_ok && b[5] == b':' && two(6, b'5'),
        _ => false,
    }
}

#[derive(Default)]
struct Ps {
    problems: Vec<Problem>,
}

type Obj = Map<String, Value>;

impl Ps {
    fn bad(&mut self, at: impl Into<String>, msg: impl Into<String>) {
        self.problems.push(Problem::new(at, ProblemCode::Shape, msg));
    }

    fn obj<'v>(&mut self, v: &'v Value, at: &str, what: &str, allowed: &[&str]) -> Option<&'v Obj> {
        let Some(m) = v.as_object() else {
            self.bad(at, format!("{what} must be an object"));
            return None;
        };
        for k in m.keys() {
            if !allowed.contains(&k.as_str()) {
                self.bad(ptr(at, k), format!("{what} has no field `{k}`"));
            }
        }
        Some(m)
    }

    fn req<'v>(&mut self, m: &'v Obj, at: &str, key: &str) -> Option<&'v Value> {
        let v = m.get(key);
        if v.is_none() {
            self.bad(at, format!("`{key}` is missing"));
        }
        v
    }

    fn string(&mut self, v: &Value, at: &str) -> Option<String> {
        match v.as_str() {
            Some(s) => Some(s.to_owned()),
            None => {
                self.bad(at, "must be text");
                None
            }
        }
    }

    fn req_str(&mut self, m: &Obj, at: &str, key: &str) -> Option<String> {
        let v = self.req(m, at, key)?;
        self.string(v, &ptr(at, key))
    }

    fn opt_str(&mut self, m: &Obj, at: &str, key: &str) -> Option<String> {
        let v = m.get(key)?;
        self.string(v, &ptr(at, key))
    }

    /// Text that must fit a pattern.
    fn checked(&mut self, s: Option<String>, at: &str, ok: fn(&str) -> bool, what: &str) -> Option<String> {
        let s = s?;
        if ok(&s) {
            Some(s)
        } else {
            self.bad(at, format!("`{s}` is not {what}"));
            None
        }
    }

    fn req_pat(&mut self, m: &Obj, at: &str, key: &str, ok: fn(&str) -> bool, what: &str) -> Option<String> {
        let s = self.req_str(m, at, key);
        self.checked(s, &ptr(at, key), ok, what)
    }

    fn opt_pat(&mut self, m: &Obj, at: &str, key: &str, ok: fn(&str) -> bool, what: &str) -> Option<String> {
        let s = self.opt_str(m, at, key);
        self.checked(s, &ptr(at, key), ok, what)
    }

    fn text_len(&mut self, s: Option<String>, at: &str, min: usize, max: usize) -> Option<String> {
        let s = s?;
        if chars_between(&s, min, max) {
            Some(s)
        } else if min > 0 && s.is_empty() {
            self.bad(at, "must not be empty");
            None
        } else {
            self.bad(at, format!("is longer than {max} characters"));
            None
        }
    }

    fn boolean(&mut self, v: &Value, at: &str) -> Option<bool> {
        match v.as_bool() {
            Some(b) => Some(b),
            None => {
                self.bad(at, "must be true or false");
                None
            }
        }
    }

    fn opt_bool(&mut self, m: &Obj, at: &str, key: &str) -> Option<bool> {
        let v = m.get(key)?;
        self.boolean(v, &ptr(at, key))
    }

    fn opt_int(&mut self, m: &Obj, at: &str, key: &str, min: u64, max: u64) -> Option<u32> {
        let v = m.get(key)?;
        let at = ptr(at, key);
        match v.as_u64() {
            Some(n) if (min..=max).contains(&n) => Some(n as u32),
            _ => {
                self.bad(at, format!("must be a whole number from {min} to {max}"));
                None
            }
        }
    }

    fn word<T: Copy>(&mut self, v: &Value, at: &str, table: &[(&str, T)]) -> Option<T> {
        let s = v.as_str();
        if let Some(found) = table.iter().find(|(k, _)| Some(*k) == s) {
            return Some(found.1);
        }
        let names: Vec<&str> = table.iter().map(|(k, _)| *k).collect();
        self.bad(at, format!("must be one of {}", names.join(", ")));
        None
    }

    fn req_word<T: Copy>(&mut self, m: &Obj, at: &str, key: &str, table: &[(&str, T)]) -> Option<T> {
        let v = self.req(m, at, key)?;
        self.word(v, &ptr(at, key), table)
    }

    fn opt_word<T: Copy>(&mut self, m: &Obj, at: &str, key: &str, table: &[(&str, T)]) -> Option<T> {
        let v = m.get(key)?;
        self.word(v, &ptr(at, key), table)
    }

    /// An optional field that names one of `modes`: `Some(None)` when it is
    /// left out, `None` when it is wrong.
    fn home_mode_field(
        &mut self,
        m: &Obj,
        at: &str,
        key: &str,
        modes: &[HomeMode],
    ) -> Option<Option<HomeMode>> {
        let Some(v) = m.get(key) else { return Some(None) };
        let table: Vec<(&str, HomeMode)> = modes.iter().map(|x| (x.as_str(), *x)).collect();
        self.word(v, &ptr(at, key), &table).map(Some)
    }

    fn array<'v>(&mut self, v: &'v Value, at: &str, min: usize, max: usize) -> Option<&'v Vec<Value>> {
        let Some(a) = v.as_array() else {
            self.bad(at, "must be a list");
            return None;
        };
        if a.len() < min {
            self.bad(at, format!("needs at least {min}"));
        }
        if a.len() > max {
            let code = ProblemCode::Limit;
            self.problems.push(Problem::new(
                at,
                code,
                format!("holds {}, at most {max}", a.len()),
            ));
        }
        Some(a)
    }

    // --- documents

    fn document(&mut self, v: &Value, at: &str) -> Option<Document> {
        let Some(m) = v.as_object() else {
            self.bad(at, "a document must be an object");
            return None;
        };
        let kind = match m.get("type").and_then(Value::as_str) {
            Some("rule") => DocKind::Rule,
            Some("routine") => DocKind::Routine,
            Some("scene") => DocKind::Scene,
            Some("recipe") => DocKind::Recipe,
            _ => {
                self.bad(ptr(at, "type"), "must be rule, routine, scene or recipe");
                return None;
            }
        };
        Some(match kind {
            DocKind::Rule => Document::Rule(self.rule(v, at)?),
            DocKind::Routine => Document::Routine(self.routine(v, at)?),
            DocKind::Scene => Document::Scene(self.scene(v, at)?),
            DocKind::Recipe => Document::Recipe(self.recipe(v, at)?),
        })
    }

    fn format(&mut self, m: &Obj, at: &str) -> Option<u64> {
        let v = self.req(m, at, "format")?;
        match v.as_u64() {
            Some(FORMAT) => Some(FORMAT),
            Some(n) if n > FORMAT => {
                self.bad(
                    ptr(at, "format"),
                    format!("format {n} is newer than this core knows: the core needs an update"),
                );
                None
            }
            _ => {
                self.bad(ptr(at, "format"), "must be 1");
                None
            }
        }
    }

    fn type_is(&mut self, m: &Obj, at: &str, kind: DocKind) -> Option<DocKind> {
        let t = self.req_str(m, at, "type")?;
        if t == kind.as_str() {
            Some(kind)
        } else {
            self.bad(ptr(at, "type"), format!("must be {}", kind.as_str()));
            None
        }
    }

    fn name(&mut self, m: &Obj, at: &str) -> Option<String> {
        let s = self.req_str(m, at, "name");
        self.text_len(s, &ptr(at, "name"), 1, 100)
    }

    fn description(&mut self, m: &Obj, at: &str, max: usize) -> Option<String> {
        let s = self.opt_str(m, at, "description");
        self.text_len(s, &ptr(at, "description"), 0, max)
    }

    fn rule(&mut self, v: &Value, at: &str) -> Option<Rule> {
        let m = self.obj(
            v,
            at,
            "a rule",
            &[
                "format",
                "type",
                "id",
                "name",
                "description",
                "enabled",
                "archived",
                "mode",
                "cooldown",
                "quiet_hours",
                "variables",
                "when",
                "if",
                "then",
                "recipe",
                "recipe_answers",
                "labels",
                "frames",
            ],
        )?;
        let format = self.format(m, at);
        let doc_type = self.type_is(m, at, DocKind::Rule);
        let id = self.req_pat(m, at, "id", is_id, "an id");
        let name = self.name(m, at);
        let description = self.description(m, at, 1000);
        let enabled = match self.req(m, at, "enabled") {
            Some(v) => self.boolean(v, &ptr(at, "enabled")),
            None => None,
        };
        let archived = match m.get("archived") {
            Some(v) => self.boolean(v, &ptr(at, "archived")),
            None => Some(false),
        };
        if archived == Some(true) && enabled == Some(true) {
            self.bad(
                ptr(at, "enabled"),
                "an archived rule stays off: take it out of the archive first",
            );
        }
        let mode = m.get("mode").map(|v| self.mode(v, &ptr(at, "mode")));
        let cooldown = self.opt_dur(m, at, "cooldown");
        let quiet_hours = self.opt_word(m, at, "quiet_hours", &[("ignore", QuietHoursRule::Ignore)]);
        let variables = m
            .get("variables")
            .map(|v| self.variables(v, &ptr(at, "variables"), 50));
        let when = self
            .req(m, at, "when")
            .and_then(|v| self.triggers(v, &ptr(at, "when")));
        let condition = m.get("if").map(|v| self.expr(v, &ptr(at, "if"), 0));
        let then = self
            .req(m, at, "then")
            .and_then(|v| self.steps(v, &ptr(at, "then"), 0));
        let recipe = self.opt_str(m, at, "recipe");
        let recipe_answers = match m.get("recipe_answers") {
            None => Some(None),
            Some(Value::Object(a)) if serde_json::to_string(a).map_or(0, |s| s.len()) <= 8 * 1024 => {
                Some(Some(a.clone()))
            }
            Some(_) => {
                self.bad(
                    ptr(at, "recipe_answers"),
                    "the recipe's answers: an object of at most 8 KiB",
                );
                None
            }
        };
        let labels = self.labels(m, at);
        let frames = self.frames(m, at, m.get("then"));
        Some(Rule {
            format: format?,
            doc_type: doc_type?,
            id: id?,
            name: name?,
            description,
            enabled: enabled?,
            archived: archived?,
            mode: flip(mode)?,
            cooldown: cooldown?,
            quiet_hours,
            variables: flip(variables)?,
            when: when?,
            condition: flip(condition)?,
            then: then?,
            recipe,
            recipe_answers: recipe_answers?,
            labels: labels?,
            frames: frames?,
        })
    }

    /// At most 20 frames, each with a title of 1 to 40 characters, one of
    /// [`FRAME_COLORS`] and 1 to 200 of the document's own step ids.
    fn frames(&mut self, m: &Obj, at: &str, steps: Option<&Value>) -> Option<Option<Vec<Frame>>> {
        let Some(v) = m.get("frames") else {
            return Some(None);
        };
        let p = ptr(at, "frames");
        let Some(a) = v.as_array().filter(|a| a.len() <= 20) else {
            self.bad(&p, "at most 20 frames");
            return None;
        };
        let mut ids: Vec<&str> = Vec::new();
        fn walk<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
            match v {
                Value::Object(o) => {
                    if o.contains_key("do")
                        && let Some(Value::String(id)) = o.get("id")
                    {
                        out.push(id);
                    }
                    o.values().for_each(|x| walk(x, out));
                }
                Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        if let Some(s) = steps {
            walk(s, &mut ids);
        }
        let mut out = Vec::new();
        for (i, f) in a.iter().enumerate() {
            let fp = idx(&p, i);
            let Some(o) = f.as_object() else {
                self.bad(&fp, "a frame: a title, a colour and steps");
                return None;
            };
            if let Some(k) = o
                .keys()
                .find(|k| !["title", "color", "steps"].contains(&k.as_str()))
            {
                self.bad(ptr(&fp, k), "not part of a frame");
                return None;
            }
            let title = o
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if title.is_empty() || title.chars().count() > 40 {
                self.bad(ptr(&fp, "title"), "a frame's title has 1 to 40 characters");
                return None;
            }
            let color = o.get("color").and_then(Value::as_str).unwrap_or_default();
            if !FRAME_COLORS.contains(&color) {
                self.bad(
                    ptr(&fp, "color"),
                    "grey, blue, green, yellow, orange, red or purple",
                );
                return None;
            }
            let Some(list) = o
                .get("steps")
                .and_then(Value::as_array)
                .filter(|l| !l.is_empty() && l.len() <= 200)
            else {
                self.bad(ptr(&fp, "steps"), "1 to 200 of its steps' ids");
                return None;
            };
            let mut steps_in: Vec<String> = Vec::new();
            for (j, x) in list.iter().enumerate() {
                let Some(id) = x.as_str().filter(|id| ids.contains(id)) else {
                    self.bad(idx(&ptr(&fp, "steps"), j), "the id of one of its steps");
                    return None;
                };
                if !steps_in.iter().any(|s| s == id) {
                    steps_in.push(id.to_owned());
                }
            }
            out.push(Frame {
                title: title.to_owned(),
                color: color.to_owned(),
                steps: steps_in,
            });
        }
        Some(Some(out))
    }

    /// At most 8 labels of 1 to 32 characters, each once (in any case).
    fn labels(&mut self, m: &Obj, at: &str) -> Option<Option<Vec<String>>> {
        let Some(v) = m.get("labels") else {
            return Some(None);
        };
        let p = ptr(at, "labels");
        let Some(a) = v.as_array().filter(|a| a.len() <= 8) else {
            self.bad(&p, "at most 8 labels");
            return None;
        };
        let mut out: Vec<String> = Vec::new();
        for (i, x) in a.iter().enumerate() {
            let s = x.as_str().map(str::trim).unwrap_or_default();
            let n = s.chars().count();
            if n == 0 || n > 32 {
                self.bad(idx(&p, i), "a label has 1 to 32 characters");
                return None;
            }
            if out.iter().any(|o| o.to_lowercase() == s.to_lowercase()) {
                self.bad(idx(&p, i), "this label is there already");
                return None;
            }
            out.push(s.to_owned());
        }
        Some(Some(out))
    }

    fn routine(&mut self, v: &Value, at: &str) -> Option<Routine> {
        let m = self.obj(
            v,
            at,
            "a routine",
            &[
                "format",
                "type",
                "id",
                "name",
                "description",
                "mode",
                "parameters",
                "variables",
                "steps",
                "labels",
                "frames",
            ],
        )?;
        let format = self.format(m, at);
        let doc_type = self.type_is(m, at, DocKind::Routine);
        let id = self.req_pat(m, at, "id", is_id, "an id");
        let name = self.name(m, at);
        let description = self.description(m, at, 1000);
        let mode = m.get("mode").map(|v| self.mode(v, &ptr(at, "mode")));
        let parameters = m
            .get("parameters")
            .map(|v| self.variables(v, &ptr(at, "parameters"), 20));
        let variables = m
            .get("variables")
            .map(|v| self.variables(v, &ptr(at, "variables"), 50));
        let steps = self
            .req(m, at, "steps")
            .and_then(|v| self.steps(v, &ptr(at, "steps"), 0));
        Some(Routine {
            format: format?,
            doc_type: doc_type?,
            id: id?,
            name: name?,
            description,
            mode: flip(mode)?,
            parameters: flip(parameters)?,
            variables: flip(variables)?,
            steps: steps?,
            labels: self.labels(m, at)?,
            frames: self.frames(m, at, m.get("steps"))?,
        })
    }

    fn scene(&mut self, v: &Value, at: &str) -> Option<Scene> {
        let m = self.obj(
            v,
            at,
            "a scene",
            &["format", "type", "id", "name", "settings", "labels"],
        )?;
        let format = self.format(m, at);
        let doc_type = self.type_is(m, at, DocKind::Scene);
        let id = self.req_pat(m, at, "id", is_id, "an id");
        let name = self.name(m, at);
        let settings = self.req(m, at, "settings").and_then(|v| {
            let at = ptr(at, "settings");
            let a = self.array(v, &at, 1, 200)?;
            let items: Vec<Option<Setting>> = a
                .iter()
                .enumerate()
                .map(|(i, s)| self.setting(s, &idx(&at, i)))
                .collect();
            items.into_iter().collect::<Option<Vec<_>>>()
        });
        Some(Scene {
            format: format?,
            doc_type: doc_type?,
            id: id?,
            name: name?,
            settings: settings?,
            labels: self.labels(m, at)?,
        })
    }

    fn setting(&mut self, v: &Value, at: &str) -> Option<Setting> {
        let m = self.obj(v, at, "a setting", &["target", "capability", "command", "args"])?;
        let target = self
            .req(m, at, "target")
            .and_then(|t| self.target(t, &ptr(at, "target")));
        let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
        let command = self.req_str(m, at, "command");
        let args = m.get("args").map(|a| self.args(a, &ptr(at, "args")));
        Some(Setting {
            target: target?,
            capability: capability?,
            command: command?,
            args: flip(args)?,
        })
    }

    fn recipe(&mut self, v: &Value, at: &str) -> Option<Recipe> {
        let m = self.obj(
            v,
            at,
            "a recipe",
            &["format", "type", "id", "name", "description", "blanks", "rule"],
        )?;
        let format = self.format(m, at);
        let doc_type = self.type_is(m, at, DocKind::Recipe);
        let id = self.req_pat(m, at, "id", is_id, "an id");
        let name = self.name(m, at);
        let description = self.description(m, at, 2000);
        let blanks = self.req(m, at, "blanks").and_then(|v| {
            let at = ptr(at, "blanks");
            let a = self.array(v, &at, 1, 20)?;
            let items: Vec<Option<BlankDef>> = a
                .iter()
                .enumerate()
                .map(|(i, b)| self.blank_def(b, &idx(&at, i)))
                .collect();
            items.into_iter().collect::<Option<Vec<_>>>()
        });
        let rule = self
            .req(m, at, "rule")
            .and_then(|v| self.rule(v, &ptr(at, "rule")));
        Some(Recipe {
            format: format?,
            doc_type: doc_type?,
            id: id?,
            name: name?,
            description,
            blanks: blanks?,
            rule: rule?,
        })
    }

    fn blank_def(&mut self, v: &Value, at: &str) -> Option<BlankDef> {
        let m = self.obj(
            v,
            at,
            "a blank",
            &["id", "title", "type", "capability", "kind", "unit", "default"],
        )?;
        let id = self.req_pat(m, at, "id", is_var, "a blank id");
        let title = self.req_str(m, at, "title");
        let title = self.text_len(title, &ptr(at, "title"), 0, 100);
        let ty = self.req_word(
            m,
            at,
            "type",
            &[
                ("part", BlankType::Part),
                ("group", BlankType::Group),
                ("value", BlankType::Value),
                ("number", BlankType::Number),
                ("duration", BlankType::Duration),
                ("time_of_day", BlankType::TimeOfDay),
                ("person", BlankType::Person),
                ("option", BlankType::Option),
            ],
        );
        let capability = self.opt_pat(m, at, "capability", is_capability, "a capability id");
        let kind = self.opt_pat(m, at, "kind", is_id, "a kind id");
        let unit = self.opt_str(m, at, "unit");
        let default = m.get("default").map(|d| self.expr(d, &ptr(at, "default"), 0));
        Some(BlankDef {
            id: id?,
            title: title?,
            ty: ty?,
            capability,
            kind,
            unit,
            default: flip(default)?,
        })
    }

    fn mode(&mut self, v: &Value, at: &str) -> Option<Mode> {
        let m = self.obj(v, at, "a mode", &["kind", "max"])?;
        let kind = self.req_word(
            m,
            at,
            "kind",
            &[
                ("ignore", ModeKind::Ignore),
                ("restart", ModeKind::Restart),
                ("queue", ModeKind::Queue),
                ("parallel", ModeKind::Parallel),
            ],
        );
        let max = self.opt_int(m, at, "max", 1, 10);
        if m.contains_key("max") && max.is_none() {
            return None;
        }
        Some(Mode { kind: kind?, max })
    }

    fn variables(&mut self, v: &Value, at: &str, max: usize) -> Option<Vec<Variable>> {
        let a = self.array(v, at, 0, max)?;
        let items: Vec<Option<Variable>> = a
            .iter()
            .enumerate()
            .map(|(i, x)| self.variable(x, &idx(at, i)))
            .collect();
        items.into_iter().collect()
    }

    fn variable(&mut self, v: &Value, at: &str) -> Option<Variable> {
        let m = self.obj(v, at, "a variable", &["name", "type", "unit", "initial", "title"])?;
        let name = self.req_pat(m, at, "name", is_var, "a variable name");
        let ty = self.req_word(
            m,
            at,
            "type",
            &[
                ("boolean", VarType::Boolean),
                ("number", VarType::Number),
                ("integer", VarType::Integer),
                ("text", VarType::Text),
                ("enum", VarType::Enum),
                ("instant", VarType::Instant),
                ("duration", VarType::Duration),
                ("time_of_day", VarType::TimeOfDay),
                ("color", VarType::Color),
                ("person", VarType::Person),
                ("list", VarType::List),
            ],
        );
        let unit = self.opt_str(m, at, "unit");
        let initial = m.get("initial").map(|e| self.expr(e, &ptr(at, "initial"), 0));
        let title = self.opt_str(m, at, "title");
        Some(Variable {
            name: name?,
            ty: ty?,
            unit,
            initial: flip(initial)?,
            title,
        })
    }

    // --- references

    fn value_ref(&mut self, v: &Value, at: &str) -> Option<ValueRef> {
        if let Some(b) = self.blank_only(v, at) {
            return b.map(|blank| ValueRef::Blank { blank });
        }
        if v.as_object()
            .is_some_and(|m| m.contains_key("place") || m.contains_key("kind"))
        {
            let m = self.obj(
                v,
                at,
                "a value of a group",
                &["place", "kind", "include_inner_places", "capability", "value"],
            )?;
            let place = self.req_pat(m, at, "place", is_place, "a place id");
            let kind = self.req_pat(m, at, "kind", is_id, "a kind id");
            let inner = self.opt_bool(m, at, "include_inner_places");
            if m.contains_key("include_inner_places") && inner.is_none() {
                return None;
            }
            let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
            let value = self.req_str(m, at, "value");
            return Some(ValueRef::Group {
                place: place?,
                kind: kind?,
                include_inner_places: inner,
                capability: capability?,
                value: value?,
            });
        }
        let m = self.obj(v, at, "a value", &["device", "part", "capability", "value"])?;
        let device = self.req_pat(m, at, "device", is_device, "a device id");
        let part = self.req_str(m, at, "part");
        let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
        let value = self.req_str(m, at, "value");
        Some(ValueRef::Ref {
            device: device?,
            part: part?,
            capability: capability?,
            value: value?,
        })
    }

    /// `Some(..)` when `v` is a blank object (`Some(None)` when it is a bad one).
    fn blank_only(&mut self, v: &Value, at: &str) -> Option<Option<String>> {
        let m = v.as_object()?;
        if !m.contains_key("blank") {
            return None;
        }
        let m = self.obj(v, at, "a blank", &["blank"])?;
        Some(self.req_pat(m, at, "blank", is_var, "a blank id"))
    }

    fn target(&mut self, v: &Value, at: &str) -> Option<Target> {
        if let Some(b) = self.blank_only(v, at) {
            return b.map(|blank| Target::Blank { blank });
        }
        let Some(m) = v.as_object() else {
            self.bad(at, "a target must be an object");
            return None;
        };
        if m.contains_key("trigger") {
            let m = self.obj(v, at, "a target", &["trigger"])?;
            let ok = m.get("trigger").and_then(Value::as_str) == Some("part");
            if !ok {
                self.bad(ptr(at, "trigger"), "must be part");
                return None;
            }
            return Some(Target::Trigger {
                trigger: TriggerPart::Part,
            });
        }
        if m.contains_key("place") || m.contains_key("kind") {
            let m = self.obj(v, at, "a group", &["place", "kind", "include_inner_places"])?;
            let place = self.req_pat(m, at, "place", is_place, "a place id");
            let kind = self.req_pat(m, at, "kind", is_id, "a kind id");
            let inner = self.opt_bool(m, at, "include_inner_places");
            if m.contains_key("include_inner_places") && inner.is_none() {
                return None;
            }
            return Some(Target::Group {
                place: place?,
                kind: kind?,
                include_inner_places: inner,
            });
        }
        let m = self.obj(v, at, "a target", &["device", "part"])?;
        let device = self.req_pat(m, at, "device", is_device, "a device id");
        let part = self.req_str(m, at, "part");
        Some(Target::Part {
            device: device?,
            part: part?,
        })
    }

    fn dur(&mut self, v: &Value, at: &str) -> Option<Dur> {
        if let Some(b) = self.blank_only(v, at) {
            return b.map(|blank| Dur::Blank { blank });
        }
        let s = self.string(v, at)?;
        if is_duration(&s) {
            Some(Dur::Iso(s))
        } else {
            self.bad(at, format!("`{s}` is not a duration such as PT5M"));
            None
        }
    }

    fn opt_dur(&mut self, m: &Obj, at: &str, key: &str) -> Option<Option<Dur>> {
        match m.get(key) {
            None => Some(None),
            Some(v) => self.dur(v, &ptr(at, key)).map(Some),
        }
    }

    fn args(&mut self, v: &Value, at: &str) -> Option<BTreeMap<String, Expr>> {
        let Some(m) = v.as_object() else {
            self.bad(at, "must be an object");
            return None;
        };
        let mut out = BTreeMap::new();
        let mut ok = true;
        for (k, x) in m {
            match self.expr(x, &ptr(at, k), 0) {
                Some(e) => {
                    out.insert(k.clone(), e);
                }
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    // --- triggers

    fn triggers(&mut self, v: &Value, at: &str) -> Option<Vec<Trigger>> {
        let a = self.array(v, at, 1, 20)?;
        let items: Vec<Option<Trigger>> = a
            .iter()
            .enumerate()
            .map(|(i, t)| self.trigger(t, &idx(at, i)))
            .collect();
        items.into_iter().collect()
    }

    fn trigger(&mut self, v: &Value, at: &str) -> Option<Trigger> {
        let Some(m) = v.as_object() else {
            self.bad(at, "a trigger must be an object");
            return None;
        };
        let kinds: &[(&str, u8)] = &[
            ("value_changes", 0),
            ("becomes_true", 1),
            ("event", 2),
            ("time", 3),
            ("sun", 4),
            ("presence", 5),
            ("system", 6),
            ("webhook", 7),
            ("best_hours", 8),
            ("home_mode", 9),
            ("message", 10),
            ("calendar", 11),
        ];
        let kind = self.req_word(m, at, "kind", kinds);
        let id = self.req_pat(m, at, "id", is_short_id, "a short id");
        let kind = kind?;
        let fields: &[&str] = match kind {
            0 => &["id", "kind", "value", "from", "to", "for"],
            1 => &["id", "kind", "expr", "for"],
            2 => &["id", "kind", "target", "capability", "event", "data"],
            3 => &["id", "kind", "at", "days"],
            4 => &["id", "kind", "event", "offset"],
            5 => &["id", "kind", "who", "which", "change", "place"],
            6 => &["id", "kind", "event", "module", "device"],
            7 => &["id", "kind", "webhook"],
            9 => &["id", "kind", "from", "to"],
            10 => chat::TRIGGER_FIELDS,
            11 => &[
                "id",
                "kind",
                "calendars",
                "moment",
                "offset",
                "of",
                "day",
                "at",
                "fields",
                "person",
                "gap",
                "to",
                "events",
                "people",
                "tags",
                "place",
                "all_day",
                "busy",
                "status",
                "words",
                "skip",
                "catch_up",
            ],
            _ => &[
                "id",
                "kind",
                "device",
                "capability",
                "value",
                "pick",
                "hours",
                "in_a_row",
                "from",
                "until",
            ],
        };
        let m = self.obj(v, at, "this trigger", fields)?;
        let what = match kind {
            0 => {
                let value = self
                    .req(m, at, "value")
                    .and_then(|x| self.value_ref(x, &ptr(at, "value")));
                let from = m.get("from").map(|x| self.expr(x, &ptr(at, "from"), 0));
                let to = m.get("to").map(|x| self.expr(x, &ptr(at, "to"), 0));
                let hold = self.opt_dur(m, at, "for");
                When::ValueChanges {
                    value: value?,
                    from: flip(from)?.map(Box::new),
                    to: flip(to)?.map(Box::new),
                    hold: hold?,
                }
            }
            1 => {
                let expr = self
                    .req(m, at, "expr")
                    .and_then(|x| self.expr(x, &ptr(at, "expr"), 0));
                let hold = self.opt_dur(m, at, "for");
                When::BecomesTrue {
                    expr: expr?,
                    hold: hold?,
                }
            }
            2 => {
                let target = self
                    .req(m, at, "target")
                    .and_then(|x| self.target(x, &ptr(at, "target")));
                let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
                let event = self.req_str(m, at, "event");
                let data = m.get("data").map(|x| self.args(x, &ptr(at, "data")));
                When::Event {
                    target: target?,
                    capability: capability?,
                    event: event?,
                    data: flip(data)?,
                }
            }
            3 => {
                let at_time = match m.get("at") {
                    Some(x) if x.is_object() => self.value_ref(x, &ptr(at, "at")).map(TimeAt::Value),
                    _ => self
                        .req_pat(m, at, "at", is_time_of_day, "a time of day such as 07:30")
                        .map(TimeAt::Fixed),
                };
                let days = match m.get("days") {
                    None => Some(None),
                    Some(d) => self.days(d, &ptr(at, "days")).map(Some),
                };
                When::Time {
                    at: at_time?,
                    days: days?,
                }
            }
            4 => {
                let event = self.req_word(
                    m,
                    at,
                    "event",
                    &[
                        ("sunrise", SunEvent::Sunrise),
                        ("sunset", SunEvent::Sunset),
                        ("dawn", SunEvent::Dawn),
                        ("dusk", SunEvent::Dusk),
                    ],
                );
                let offset = self.opt_pat(m, at, "offset", is_offset, "an offset such as -PT20M");
                if m.contains_key("offset") && offset.is_none() {
                    return None;
                }
                When::Sun {
                    event: event?,
                    offset,
                }
            }
            5 => {
                let who = self.req(m, at, "who").and_then(|w| {
                    let at = ptr(at, "who");
                    if w.is_string() {
                        self.word(
                            w,
                            &at,
                            &[
                                ("anyone", WhoAll::Anyone),
                                ("everyone", WhoAll::Everyone),
                                ("visitors", WhoAll::Visitors),
                            ],
                        )
                        .map(Who::All)
                    } else {
                        self.people(w, &at).map(Who::People)
                    }
                });
                let change = self.req_word(
                    m,
                    at,
                    "change",
                    &[
                        ("arrives", PresenceChange::Arrives),
                        ("leaves", PresenceChange::Leaves),
                        ("falls_asleep", PresenceChange::FallsAsleep),
                        ("wakes_up", PresenceChange::WakesUp),
                    ],
                );
                let which = match m.get("which") {
                    None => Some(None),
                    Some(w) => self
                        .word(
                            w,
                            &ptr(at, "which"),
                            &[
                                ("each", Which::Each),
                                ("first", Which::First),
                                ("last", Which::Last),
                            ],
                        )
                        .map(Some),
                };
                let place = self.req_pat(
                    m,
                    at,
                    "place",
                    is_presence_place,
                    "the home's place or a zone's id",
                );
                When::Presence {
                    who: who?,
                    which: which?,
                    change: change?,
                    place: place?,
                }
            }
            6 => {
                let event = self.req_word(
                    m,
                    at,
                    "event",
                    &[
                        ("started", SystemKind::Started),
                        ("module_failed", SystemKind::ModuleFailed),
                        ("module_recovered", SystemKind::ModuleRecovered),
                        ("device_unavailable", SystemKind::DeviceUnavailable),
                        ("device_available", SystemKind::DeviceAvailable),
                        ("device_left", SystemKind::DeviceLeft),
                    ],
                );
                let module = self.opt_str(m, at, "module");
                let device = self.opt_pat(m, at, "device", is_device, "a device id");
                if m.contains_key("device") && device.is_none() {
                    return None;
                }
                When::System {
                    event: event?,
                    module,
                    device,
                }
            }
            7 => {
                let webhook = self.req_pat(
                    m,
                    at,
                    "webhook",
                    is_webhook,
                    "a webhook id: w_ and 16 to 64 letters, digits, - or _",
                );
                When::Webhook { webhook: webhook? }
            }
            9 => {
                let from = self.home_mode_field(m, at, "from", &HomeMode::ALL);
                let to = self.home_mode_field(m, at, "to", &HomeMode::ALL);
                When::HomeMode { from: from?, to: to? }
            }
            10 => self.message_trigger(m, at)?,
            11 => When::Calendar(Box::new(self.calendar_trigger(m, at)?)),
            _ => {
                let device = self.req_pat(m, at, "device", is_device, "a device id");
                let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
                let value = self.req_str(m, at, "value");
                let pick = self.req_word(
                    m,
                    at,
                    "pick",
                    &[("lowest", Pick::Lowest), ("highest", Pick::Highest)],
                );
                let hours = self.opt_int(m, at, "hours", 1, 24);
                if !m.contains_key("hours") {
                    self.bad(ptr(at, "hours"), "how many hours: a whole number from 1 to 24");
                }
                let in_a_row = self.opt_bool(m, at, "in_a_row");
                if m.contains_key("in_a_row") && in_a_row.is_none() {
                    return None;
                }
                let from = match m.get("from") {
                    None => Some(None),
                    Some(_) => self
                        .req_pat(m, at, "from", is_time_of_day, "a time of day such as 22:00")
                        .map(Some),
                };
                let until = self.req_pat(m, at, "until", is_time_of_day, "a time of day such as 07:00");
                When::BestHours {
                    device: device?,
                    capability: capability?,
                    value: value?,
                    pick: pick?,
                    hours: hours?,
                    in_a_row,
                    from: from?,
                    until: until?,
                }
            }
        };
        Some(Trigger { id: id?, what })
    }

    /// A `calendar` trigger's fields (rules.md, "Calendars in rules"). The
    /// limits of numbers and lists are the check's.
    fn calendar_trigger(&mut self, m: &Obj, at: &str) -> Option<CalendarTrigger> {
        let calendars = match m.get("calendars") {
            None => Some(None),
            Some(v) => self.calendar_ids(v, &ptr(at, "calendars"), 1).map(Some),
        };
        let moment = self.req_word(
            m,
            at,
            "moment",
            &[
                ("starts", Moment::Starts),
                ("ends", Moment::Ends),
                ("day", Moment::Day),
                ("reminder", Moment::Reminder),
                ("added", Moment::Added),
                ("changed", Moment::Changed),
                ("removed", Moment::Removed),
                ("busy", Moment::Busy),
                ("free", Moment::Free),
                ("day_type", Moment::DayType),
            ],
        );
        let offset = self.opt_pat(m, at, "offset", is_day_offset, "an offset such as -PT2H or -P1D");
        let of = match m.get("of") {
            None => Some(None),
            Some(v) => self
                .word(
                    v,
                    &ptr(at, "of"),
                    &[("starts", Edge::Starts), ("ends", Edge::Ends)],
                )
                .map(Some),
        };
        let day = match m.get("day") {
            None => Some(None),
            Some(v) => match v.as_i64() {
                Some(n) if (-1000..=1000).contains(&n) => Some(Some(n as i32)),
                _ => {
                    self.bad(ptr(at, "day"), "must be a whole number of days");
                    None
                }
            },
        };
        let time = self.opt_pat(m, at, "at", is_time_of_day, "a time of day such as 19:00");
        let fields = match m.get("fields") {
            None => Some(None),
            Some(v) => self.word_list(v, &ptr(at, "fields"), CHANGED_FIELDS).map(Some),
        };
        let person = self.opt_pat(m, at, "person", is_person, "a person id");
        let gap = self.opt_pat(
            m,
            at,
            "gap",
            is_minutes,
            "a duration in hours and minutes such as PT15M",
        );
        let to = match m.get("to") {
            None => Some(None),
            Some(v) => self.day_type(v, &ptr(at, "to")).map(Some),
        };
        let people = match m.get("people") {
            None => Some(None),
            Some(v) => self.people(v, &ptr(at, "people")).map(Some),
        };
        let tags = match m.get("tags") {
            None => Some(None),
            Some(v) => self.texts(v, &ptr(at, "tags"), 32).map(Some),
        };
        let events = match m.get("events") {
            None => Some(None),
            Some(v) => self
                .texts(v, &ptr(at, "events"), crate::calendar::MAX_UID)
                .map(Some),
        };
        let place = self.opt_str(m, at, "place");
        let place = match place {
            Some(p) => self.text_len(Some(p), &ptr(at, "place"), 1, 200).map(Some),
            None => Some(None),
        };
        let all_day = self.opt_bool(m, at, "all_day");
        let busy = self.opt_bool(m, at, "busy");
        let status = match m.get("status") {
            None => Some(None),
            Some(v) => self
                .word_list(v, &ptr(at, "status"), &["confirmed", "tentative", "cancelled"])
                .map(|l| {
                    l.iter()
                        .map(|s| match s.as_str() {
                            "tentative" => Status::Tentative,
                            "cancelled" => Status::Cancelled,
                            _ => Status::Confirmed,
                        })
                        .collect()
                })
                .map(Some),
        };
        let words = match m.get("words") {
            None => Some(None),
            Some(v) => self.title_words(v, &ptr(at, "words")).map(Some),
        };
        let skip = match m.get("skip") {
            None => Some(None),
            Some(v) => self
                .word(
                    v,
                    &ptr(at, "skip"),
                    &[
                        ("this_rule", Skip::ThisRule),
                        ("any_rule", Skip::AnyRule),
                        ("none", Skip::None),
                    ],
                )
                .map(Some),
        };
        let catch_up = match m.get("catch_up") {
            None => Some(None),
            Some(v) => self.catch_up(v, &ptr(at, "catch_up")).map(Some),
        };
        for (key, ok) in [
            ("offset", offset.is_some()),
            ("at", time.is_some()),
            ("person", person.is_some()),
            ("gap", gap.is_some()),
            ("all_day", all_day.is_some()),
            ("busy", busy.is_some()),
        ] {
            if m.contains_key(key) && !ok {
                return None;
            }
        }
        Some(CalendarTrigger {
            calendars: calendars?,
            moment: moment?,
            offset,
            of: of?,
            day: day?,
            at: time,
            fields: fields?,
            person,
            gap,
            to: to?,
            events: events?,
            people: people?,
            tags: tags?,
            place: place?,
            all_day,
            busy,
            status: status?,
            words: words?,
            skip: skip?,
            catch_up: catch_up?,
        })
    }

    /// Calendars a rule names: devices and the home's holiday layers.
    fn calendar_ids(&mut self, v: &Value, at: &str, min: usize) -> Option<Vec<String>> {
        let a = self.array(v, at, min, crate::calendar::MAX_CALENDARS)?;
        let mut out: Vec<String> = Vec::new();
        let mut ok = true;
        for (i, x) in a.iter().enumerate() {
            let s = self.string(x, &idx(at, i));
            match self.checked(
                s,
                &idx(at, i),
                is_calendar_id,
                "a calendar: a device id or holidays:<area>",
            ) {
                Some(s) if out.contains(&s) => {
                    self.bad(idx(at, i), "a calendar is named twice");
                    ok = false;
                }
                Some(s) => out.push(s),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    /// Words from a fixed list, each once.
    fn word_list(&mut self, v: &Value, at: &str, allowed: &[&str]) -> Option<Vec<String>> {
        let a = self.array(v, at, 1, allowed.len())?;
        let table: Vec<(&str, &str)> = allowed.iter().map(|w| (*w, *w)).collect();
        let mut out: Vec<String> = Vec::new();
        let mut ok = true;
        for (i, x) in a.iter().enumerate() {
            match self.word(x, &idx(at, i), &table) {
                Some(w) if out.iter().any(|o| o == w) => {
                    self.bad(idx(at, i), "listed twice");
                    ok = false;
                }
                Some(w) => out.push(w.to_owned()),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    /// Texts of one to `max` characters, each once.
    fn texts(&mut self, v: &Value, at: &str, max: usize) -> Option<Vec<String>> {
        let a = self.array(v, at, 1, 100)?;
        let mut out: Vec<String> = Vec::new();
        let mut ok = true;
        for (i, x) in a.iter().enumerate() {
            let s = self.string(x, &idx(at, i));
            match self.text_len(s, &idx(at, i), 1, max) {
                Some(s) if out.contains(&s) => {
                    self.bad(idx(at, i), "listed twice");
                    ok = false;
                }
                Some(s) => out.push(s),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn day_type(&mut self, v: &Value, at: &str) -> Option<DayType> {
        let table: Vec<(&str, DayType)> = DayType::ALL.iter().map(|d| (d.as_str(), *d)).collect();
        self.word(v, at, &table)
    }

    fn title_words(&mut self, v: &Value, at: &str) -> Option<TitleWords> {
        let m = self.obj(v, at, "words", &["match", "words"])?;
        let matching = self.req_word(
            m,
            at,
            "match",
            &[
                ("any", WordsMatch::Any),
                ("all", WordsMatch::All),
                ("none", WordsMatch::None),
            ],
        );
        let words = self.req(m, at, "words").and_then(|w| {
            let a = self.array(w, &ptr(at, "words"), 1, 1000)?;
            let mut out = Vec::new();
            let mut ok = true;
            for (i, x) in a.iter().enumerate() {
                let s = self.string(x, &idx(&ptr(at, "words"), i));
                match self.text_len(s, &idx(&ptr(at, "words"), i), 1, crate::calendar::MAX_WORD_LEN) {
                    Some(s) => out.push(s),
                    None => ok = false,
                }
            }
            ok.then_some(out)
        });
        Some(TitleWords {
            matching: matching?,
            words: words?,
        })
    }

    fn catch_up(&mut self, v: &Value, at: &str) -> Option<CatchUp> {
        let m = self.obj(v, at, "catch_up", &["policy", "within"])?;
        let policy = self.req_word(
            m,
            at,
            "policy",
            &[("skip", CatchUpPolicy::Skip), ("late", CatchUpPolicy::Late)],
        );
        let within = self.opt_pat(
            m,
            at,
            "within",
            is_minutes,
            "a duration in hours and minutes such as PT30M",
        );
        if m.contains_key("within") && within.is_none() {
            return None;
        }
        Some(CatchUp {
            policy: policy?,
            within,
        })
    }

    fn days(&mut self, v: &Value, at: &str) -> Option<Vec<DayPick>> {
        let a = self.array(v, at, 0, 14)?;
        let mut table: Vec<(&str, DayPick)> = vec![
            ("mon", DayPick::Week(Weekday::Mon)),
            ("tue", DayPick::Week(Weekday::Tue)),
            ("wed", DayPick::Week(Weekday::Wed)),
            ("thu", DayPick::Week(Weekday::Thu)),
            ("fri", DayPick::Week(Weekday::Fri)),
            ("sat", DayPick::Week(Weekday::Sat)),
            ("sun", DayPick::Week(Weekday::Sun)),
        ];
        table.extend(DayType::ALL.iter().map(|d| (d.as_str(), DayPick::Type(*d))));
        let mut out: Vec<DayPick> = Vec::new();
        let mut ok = true;
        for (i, d) in a.iter().enumerate() {
            match self.word(d, &idx(at, i), &table) {
                Some(w) if out.contains(&w) => {
                    self.bad(idx(at, i), "a day is listed twice");
                    ok = false;
                }
                Some(w) => out.push(w),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn people(&mut self, v: &Value, at: &str) -> Option<Vec<String>> {
        let a = self.array(v, at, 1, 100)?;
        let mut out = Vec::new();
        let mut ok = true;
        for (i, p) in a.iter().enumerate() {
            let s = self.string(p, &idx(at, i));
            match self.checked(s, &idx(at, i), is_person, "a person id") {
                Some(s) => out.push(s),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    // --- steps

    fn retry(&mut self, v: &Value, at: &str) -> Option<Retry> {
        let m = self.obj(v, at, "a retry", &["times", "gap"])?;
        let times = self.opt_int(m, at, "times", 1, 5);
        if times.is_none() {
            self.bad(ptr(at, "times"), "times is 1 to 5");
        }
        let gap = self.req(m, at, "gap").and_then(|x| self.dur(x, &ptr(at, "gap")));
        Some(Retry {
            times: times? as u8,
            gap: gap?,
        })
    }

    fn reminder(&mut self, v: &Value, at: &str, depth: u32) -> Option<Reminder> {
        let m = self.obj(v, at, "a reminder", &["after", "steps"])?;
        let after = self
            .req(m, at, "after")
            .and_then(|x| self.dur(x, &ptr(at, "after")));
        let steps = self
            .req(m, at, "steps")
            .and_then(|x| self.steps(x, &ptr(at, "steps"), depth + 1));
        Some(Reminder {
            after: after?,
            steps: steps?,
        })
    }

    fn steps(&mut self, v: &Value, at: &str, depth: u32) -> Option<Vec<Step>> {
        if depth > 32 {
            self.bad(at, "steps are nested too deep");
            return None;
        }
        let a = self.array(v, at, 1, 100)?;
        let items: Vec<Option<Step>> = a
            .iter()
            .enumerate()
            .map(|(i, s)| self.step(s, &idx(at, i), depth))
            .collect();
        items.into_iter().collect()
    }

    fn step(&mut self, v: &Value, at: &str, depth: u32) -> Option<Step> {
        let Some(m) = v.as_object() else {
            self.bad(at, "a step must be an object");
            return None;
        };
        let kinds: &[(&str, u8)] = &[
            ("command", 0),
            ("delay", 1),
            ("wait_until", 2),
            ("wait_for", 3),
            ("if", 4),
            ("repeat", 5),
            ("parallel", 6),
            ("set", 7),
            ("run_routine", 8),
            ("apply_scene", 9),
            ("notify", 10),
            ("stop", 11),
            ("snapshot", 12),
            ("restore", 13),
            ("presence", 14),
            ("switch_rule", 15),
            ("ask_ai", 16),
            ("say", 17),
            ("stop_runs", 18),
            ("set_home_mode", 19),
            ("web_request", 20),
            ("send_message", 21),
        ];
        let kind = self.req_word(m, at, "do", kinds);
        let id = self.req_pat(m, at, "id", is_short_id, "a short id");
        let kind = kind?;
        let own: &[&str] = match kind {
            0 => &[
                "target",
                "capability",
                "command",
                "args",
                "wait_for_outcome",
                "timeout",
                "retry",
                "failed",
            ],
            1 => &["for"],
            2 => &["expr", "for", "timeout", "on_timeout", "timed_out", "reminder"],
            3 => &["trigger", "timeout", "on_timeout", "timed_out", "reminder"],
            4 => &["branches", "else"],
            5 => &[
                "count",
                "while",
                "until",
                "for_each",
                "max",
                "timeout",
                "on_timeout",
                "steps",
            ],
            6 => &["branches", "continue_after", "others"],
            7 => &["variable", "value"],
            8 => &["routine", "args", "wait"],
            9 => &["scene", "transition"],
            10 => &[
                "to",
                "title",
                "message",
                "importance",
                "actions",
                "wait",
                "answer_into",
                "picture",
            ],
            11 => &["reason", "error"],
            12 => &["targets", "capabilities", "into"],
            14 => &["person", "set"],
            15 => &["rule", "on"],
            16 => ask_ai::FIELDS,
            20 => web_request::FIELDS,
            21 => chat::FIELDS,
            17 => &["text", "voice", "voice_name", "on", "volume", "retry", "failed"],
            18 => &["rule", "routine"],
            19 => &["mode"],
            _ => &["from", "transition"],
        };
        let mut fields = vec!["id", "do", "enabled", "on_failure", "note"];
        fields.extend_from_slice(own);
        let m = self.obj(v, at, "this step", &fields)?;
        let enabled = self.opt_bool(m, at, "enabled");
        let note = {
            let s = self.opt_str(m, at, "note");
            self.text_len(s, &ptr(at, "note"), 1, 500)
        };
        let on_failure = self.opt_word(
            m,
            at,
            "on_failure",
            &[("stop", OnFailure::Stop), ("continue", OnFailure::Continue)],
        );
        let on_timeout = |p: &mut Ps| -> Option<Option<OnTimeout>> {
            match m.get("on_timeout") {
                None => Some(None),
                Some(x) => p
                    .word(
                        x,
                        &ptr(at, "on_timeout"),
                        &[("continue", OnTimeout::Continue), ("stop", OnTimeout::Stop)],
                    )
                    .map(Some),
            }
        };
        let what = match kind {
            0 => {
                let target = self
                    .req(m, at, "target")
                    .and_then(|x| self.target(x, &ptr(at, "target")));
                let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
                let command = self.req_str(m, at, "command");
                let args = m.get("args").map(|x| self.args(x, &ptr(at, "args")));
                let wait = self.opt_bool(m, at, "wait_for_outcome");
                let timeout = self.opt_dur(m, at, "timeout");
                let retry = m.get("retry").map(|x| self.retry(x, &ptr(at, "retry")));
                let failed = m
                    .get("failed")
                    .map(|x| self.steps(x, &ptr(at, "failed"), depth + 1));
                Do::Command {
                    target: target?,
                    capability: capability?,
                    command: command?,
                    args: flip(args)?,
                    wait_for_outcome: wait,
                    timeout: timeout?,
                    retry: flip(retry)?,
                    failed: flip(failed)?,
                }
            }
            1 => {
                let dur = self
                    .req(m, at, "for")
                    .and_then(|x| self.expr(x, &ptr(at, "for"), 0));
                Do::Delay { dur: dur? }
            }
            2 => {
                let expr = self
                    .req(m, at, "expr")
                    .and_then(|x| self.expr(x, &ptr(at, "expr"), 0));
                let hold = self.opt_dur(m, at, "for");
                let timeout = self
                    .req(m, at, "timeout")
                    .and_then(|x| self.dur(x, &ptr(at, "timeout")));
                let ot = on_timeout(self);
                let late = m
                    .get("timed_out")
                    .map(|x| self.steps(x, &ptr(at, "timed_out"), depth + 1));
                let reminder = m
                    .get("reminder")
                    .map(|x| self.reminder(x, &ptr(at, "reminder"), depth));
                Do::WaitUntil {
                    expr: expr?,
                    hold: hold?,
                    timeout: timeout?,
                    on_timeout: ot?,
                    timed_out: flip(late)?,
                    reminder: flip(reminder)?,
                }
            }
            3 => {
                let trigger = self
                    .req(m, at, "trigger")
                    .and_then(|x| self.trigger(x, &ptr(at, "trigger")));
                let timeout = self
                    .req(m, at, "timeout")
                    .and_then(|x| self.dur(x, &ptr(at, "timeout")));
                let ot = on_timeout(self);
                let late = m
                    .get("timed_out")
                    .map(|x| self.steps(x, &ptr(at, "timed_out"), depth + 1));
                let reminder = m
                    .get("reminder")
                    .map(|x| self.reminder(x, &ptr(at, "reminder"), depth));
                Do::WaitFor {
                    trigger: Box::new(trigger?),
                    timeout: timeout?,
                    on_timeout: ot?,
                    timed_out: flip(late)?,
                    reminder: flip(reminder)?,
                }
            }
            4 => {
                let branches = self.req(m, at, "branches").and_then(|x| {
                    let at = ptr(at, "branches");
                    let a = self.array(x, &at, 1, 10)?;
                    let items: Vec<Option<Branch>> = a
                        .iter()
                        .enumerate()
                        .map(|(i, b)| {
                            let at = idx(&at, i);
                            let bm = self.obj(b, &at, "a branch", &["when", "then"])?;
                            let when = self
                                .req(bm, &at, "when")
                                .and_then(|w| self.expr(w, &ptr(&at, "when"), 0));
                            let then = self
                                .req(bm, &at, "then")
                                .and_then(|t| self.steps(t, &ptr(&at, "then"), depth + 1));
                            Some(Branch {
                                when: when?,
                                then: then?,
                            })
                        })
                        .collect();
                    items.into_iter().collect::<Option<Vec<_>>>()
                });
                let otherwise = m.get("else").map(|x| self.steps(x, &ptr(at, "else"), depth + 1));
                Do::If {
                    branches: branches?,
                    otherwise: flip(otherwise)?,
                }
            }
            5 => {
                let present: Vec<&str> = ["count", "while", "until", "for_each"]
                    .into_iter()
                    .filter(|k| m.contains_key(*k))
                    .collect();
                if present.len() != 1 {
                    self.bad(at, "a repeat has exactly one of count, while, until and for_each");
                }
                let count = m.get("count").map(|x| self.expr(x, &ptr(at, "count"), 0));
                let while_ = m.get("while").map(|x| self.expr(x, &ptr(at, "while"), 0));
                let until = m.get("until").map(|x| self.expr(x, &ptr(at, "until"), 0));
                let for_each = m.get("for_each").map(|x| {
                    let at = ptr(at, "for_each");
                    let fm = self.obj(x, &at, "for_each", &["items", "as"])?;
                    let items = self
                        .req(fm, &at, "items")
                        .and_then(|i| self.expr(i, &ptr(&at, "items"), 0));
                    let var = self.req_pat(fm, &at, "as", is_var, "a variable name");
                    Some(ForEach {
                        items: items?,
                        var: var?,
                    })
                });
                let max = self.opt_int(m, at, "max", 1, 1000);
                if m.contains_key("max") && max.is_none() {
                    return None;
                }
                let timeout = self.opt_dur(m, at, "timeout");
                let ot = on_timeout(self);
                let steps = self
                    .req(m, at, "steps")
                    .and_then(|x| self.steps(x, &ptr(at, "steps"), depth + 1));
                Do::Repeat {
                    count: flip(count)?.map(Box::new),
                    while_: flip(while_)?.map(Box::new),
                    until: flip(until)?.map(Box::new),
                    for_each: flip(for_each)?.map(Box::new),
                    max,
                    timeout: timeout?,
                    on_timeout: ot?,
                    steps: steps?,
                }
            }
            6 => {
                let branches = self.req(m, at, "branches").and_then(|x| {
                    let at = ptr(at, "branches");
                    let a = self.array(x, &at, 2, 10)?;
                    let items: Vec<Option<Vec<Step>>> = a
                        .iter()
                        .enumerate()
                        .map(|(i, b)| self.steps(b, &idx(&at, i), depth + 1))
                        .collect();
                    items.into_iter().collect::<Option<Vec<_>>>()
                });
                let continue_after = self.opt_int(m, at, "continue_after", 1, 10);
                if m.contains_key("continue_after") && continue_after.is_none() {
                    return None;
                }
                let others = self.opt_word(
                    m,
                    at,
                    "others",
                    &[("finish", Others::Finish), ("stop", Others::Stop)],
                );
                if m.contains_key("others") && others.is_none() {
                    return None;
                }
                Do::Parallel {
                    branches: branches?,
                    continue_after,
                    others,
                }
            }
            7 => {
                let variable = self.req_pat(m, at, "variable", is_var, "a variable name");
                let value = self
                    .req(m, at, "value")
                    .and_then(|x| self.expr(x, &ptr(at, "value"), 0));
                Do::Set {
                    variable: variable?,
                    value: value?,
                }
            }
            8 => {
                let routine = self.req_pat(m, at, "routine", is_id, "a routine id");
                let args = m.get("args").map(|x| self.args(x, &ptr(at, "args")));
                let wait = self.opt_bool(m, at, "wait");
                Do::RunRoutine {
                    routine: routine?,
                    args: flip(args)?,
                    wait,
                }
            }
            9 => {
                let scene = self.req_pat(m, at, "scene", is_id, "a scene id");
                let transition = self.opt_pat(m, at, "transition", is_duration, "a duration such as PT2S");
                if m.contains_key("transition") && transition.is_none() {
                    return None;
                }
                Do::ApplyScene {
                    scene: scene?,
                    transition,
                }
            }
            10 => {
                let to = self.req(m, at, "to").and_then(|x| {
                    let at = ptr(at, "to");
                    if x.is_string() {
                        self.word(
                            x,
                            &at,
                            &[
                                ("everyone", RecipientsAll::Everyone),
                                ("everyone_home", RecipientsAll::EveryoneHome),
                            ],
                        )
                        .map(Recipients::All)
                    } else {
                        self.people_and_groups(x, &at, chat::MAX_NOTIFY_TO, false)
                            .map(Recipients::People)
                    }
                });
                let title = m.get("title").map(|x| self.text_parts(x, &ptr(at, "title")));
                let message = self
                    .req(m, at, "message")
                    .and_then(|x| self.text_parts(x, &ptr(at, "message")));
                let importance = self.opt_word(
                    m,
                    at,
                    "importance",
                    &[
                        ("low", Importance::Low),
                        ("normal", Importance::Normal),
                        ("high", Importance::High),
                    ],
                );
                let actions = m.get("actions").map(|x| self.actions(x, &ptr(at, "actions")));
                let wait = self.opt_dur(m, at, "wait");
                let answer_into = self.opt_pat(m, at, "answer_into", is_var, "a variable name");
                let picture = m.get("picture").map(|x| {
                    let at = ptr(at, "picture");
                    match self.target(x, &at)? {
                        Target::Group { .. } => {
                            self.bad(
                                at,
                                "a picture comes from one camera: a device's part, or the part that fired",
                            );
                            None
                        }
                        t => Some(t),
                    }
                });
                Do::Notify {
                    to: to?,
                    title: flip(title)?,
                    message: message?,
                    importance,
                    actions: flip(actions)?,
                    wait: wait?,
                    answer_into,
                    picture: flip(picture)?,
                }
            }
            11 => {
                let reason = self.opt_str(m, at, "reason");
                let reason = self.text_len(reason, &ptr(at, "reason"), 0, 200);
                let error = self.opt_bool(m, at, "error");
                Do::Stop { reason, error }
            }
            12 => {
                let targets = self.req(m, at, "targets").and_then(|x| {
                    let at = ptr(at, "targets");
                    let a = self.array(x, &at, 1, 50)?;
                    let items: Vec<Option<Target>> = a
                        .iter()
                        .enumerate()
                        .map(|(i, t)| self.target(t, &idx(&at, i)))
                        .collect();
                    items.into_iter().collect::<Option<Vec<_>>>()
                });
                let capabilities = self.req(m, at, "capabilities").and_then(|x| {
                    let at = ptr(at, "capabilities");
                    let a = self.array(x, &at, 1, 50)?;
                    let mut out: Vec<String> = Vec::new();
                    let mut ok = true;
                    for (i, c) in a.iter().enumerate() {
                        let s = self.string(c, &idx(&at, i));
                        match self.checked(s, &idx(&at, i), is_capability, "a capability id") {
                            Some(s) if out.contains(&s) => {
                                self.bad(idx(&at, i), "a capability is listed twice");
                                ok = false;
                            }
                            Some(s) => out.push(s),
                            None => ok = false,
                        }
                    }
                    ok.then_some(out)
                });
                let into = self.req_pat(m, at, "into", is_var, "a variable name");
                Do::Snapshot {
                    targets: targets?,
                    capabilities: capabilities?,
                    into: into?,
                }
            }
            14 => {
                let person = self.req_pat(
                    m,
                    at,
                    "person",
                    |s| s == EVERYONE_HOME || is_person(s),
                    "a person id or everyone_home",
                );
                let set = self.req_word(
                    m,
                    at,
                    "set",
                    &[
                        ("home", PresenceSet::Home),
                        ("away", PresenceSet::Away),
                        ("asleep", PresenceSet::Asleep),
                        ("awake", PresenceSet::Awake),
                    ],
                );
                Do::Presence {
                    person: person?,
                    set: set?,
                }
            }
            15 => {
                let rule = self.req_pat(m, at, "rule", is_id, "a rule id");
                let on = self.opt_bool(m, at, "on");
                if on.is_none() {
                    self.bad(ptr(at, "on"), "must be true or false");
                }
                Do::SwitchRule { rule: rule?, on: on? }
            }
            18 => {
                let rule = self.opt_pat(m, at, "rule", is_id, "a rule id");
                let routine = self.opt_pat(m, at, "routine", is_id, "a routine id");
                let one = (rule.is_some() != routine.is_some()).then_some(());
                if one.is_none() {
                    self.bad(ptr(at, "rule"), "a rule or a routine, one of the two");
                }
                one?;
                Do::StopRuns { rule, routine }
            }
            19 => {
                let set = [HomeMode::Home, HomeMode::Away, HomeMode::Night];
                if !m.contains_key("mode") {
                    self.bad(ptr(at, "mode"), "is required");
                    return None;
                }
                let mode = self.home_mode_field(m, at, "mode", &set)??;
                Do::SetHomeMode { mode }
            }
            16 => self.ask_ai(m, at, depth)?,
            20 => self.web_request(m, at, depth)?,
            21 => self.send_message(m, at, depth)?,
            17 => {
                let text = self
                    .req(m, at, "text")
                    .and_then(|x| self.text_parts(x, &ptr(at, "text")));
                let voice = self.req(m, at, "voice").and_then(|x| {
                    let at = ptr(at, "voice");
                    match self.target(x, &at)? {
                        Target::Group { .. } => {
                            self.bad(
                                at,
                                "a voice is one device's part, the part that fired, or a blank",
                            );
                            None
                        }
                        t => Some(t),
                    }
                });
                let voice_name = {
                    let s = self.opt_str(m, at, "voice_name");
                    self.text_len(s, &ptr(at, "voice_name"), 1, 100)
                };
                if m.contains_key("voice_name") && voice_name.is_none() {
                    return None;
                }
                let on = self.req(m, at, "on").and_then(|x| {
                    let at = ptr(at, "on");
                    let a = self.array(x, &at, 1, MAX_SAY_TARGETS)?;
                    let items: Vec<Option<Target>> = a
                        .iter()
                        .enumerate()
                        .map(|(i, t)| self.target(t, &idx(&at, i)))
                        .collect();
                    items.into_iter().collect::<Option<Vec<_>>>()
                });
                let volume = match m.get("volume") {
                    None => Some(None),
                    Some(v) => match v.as_f64().filter(|n| (0.0..=100.0).contains(n)) {
                        Some(n) => Some(Some(n)),
                        None => {
                            self.bad(ptr(at, "volume"), "must be a number of percent from 0 to 100");
                            None
                        }
                    },
                };
                let retry = m.get("retry").map(|x| self.retry(x, &ptr(at, "retry")));
                let failed = m
                    .get("failed")
                    .map(|x| self.steps(x, &ptr(at, "failed"), depth + 1));
                Do::Say {
                    text: text?,
                    voice: voice?,
                    voice_name,
                    on: on?,
                    volume: volume?,
                    retry: flip(retry)?,
                    failed: flip(failed)?,
                }
            }
            _ => {
                let from = self.req_pat(m, at, "from", is_var, "a variable name");
                let transition = self.opt_dur(m, at, "transition");
                Do::Restore {
                    from: from?,
                    transition: transition?,
                }
            }
        };
        if (m.contains_key("enabled") && enabled.is_none())
            || (m.contains_key("on_failure") && on_failure.is_none())
        {
            return None;
        }
        Some(Step {
            id: id?,
            enabled,
            on_failure,
            note,
            what,
        })
    }

    fn text_parts(&mut self, v: &Value, at: &str) -> Option<Vec<TextPart>> {
        let a = self.array(v, at, 1, 20)?;
        let items: Vec<Option<TextPart>> = a
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let at = idx(at, i);
                let Some(m) = x.as_object() else {
                    self.bad(&at, "a text part must be an object");
                    return None;
                };
                if m.contains_key("expr") {
                    let m = self.obj(x, &at, "a text part", &["expr"])?;
                    let e = self
                        .req(m, &at, "expr")
                        .and_then(|e| self.expr(e, &ptr(&at, "expr"), 0));
                    Some(TextPart::Expr { expr: e? })
                } else {
                    let m = self.obj(x, &at, "a text part", &["text"])?;
                    let t = self.req_str(m, &at, "text");
                    let t = self.text_len(t, &ptr(&at, "text"), 0, 500);
                    Some(TextPart::Text { text: t? })
                }
            })
            .collect();
        items.into_iter().collect()
    }

    fn actions(&mut self, v: &Value, at: &str) -> Option<Vec<ActionDef>> {
        let a = self.array(v, at, 0, 3)?;
        let items: Vec<Option<ActionDef>> = a
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let at = idx(at, i);
                let Some(m) = x.as_object() else {
                    self.bad(&at, "an action must be an object");
                    return None;
                };
                if m.contains_key("routine") {
                    let m = self.obj(x, &at, "an action", &["label", "routine"])?;
                    let label = self.req_str(m, &at, "label");
                    let label = self.text_len(label, &ptr(&at, "label"), 0, 30);
                    let routine = self.req_pat(m, &at, "routine", is_id, "a routine id");
                    Some(ActionDef::Routine {
                        label: label?,
                        routine: routine?,
                    })
                } else {
                    let m = self.obj(x, &at, "an action", &["label", "answer"])?;
                    let label = self.req_str(m, &at, "label");
                    let label = self.text_len(label, &ptr(&at, "label"), 0, 30);
                    let answer = self.req_pat(m, &at, "answer", is_var, "an answer id");
                    Some(ActionDef::Answer {
                        label: label?,
                        answer: answer?,
                    })
                }
            })
            .collect();
        items.into_iter().collect()
    }

    // --- expressions

    fn expr(&mut self, v: &Value, at: &str, depth: u32) -> Option<Expr> {
        if depth > 64 {
            self.bad(at, "the expression is nested too deep");
            return None;
        }
        let Some(m) = v.as_object() else {
            self.bad(at, "an expression must be an object");
            return None;
        };
        let has = |k: &str| m.contains_key(k);
        if has("count") {
            let m = self.obj(v, at, "count", &["count", "capability", "value", "equals"])?;
            let count = self
                .req(m, at, "count")
                .and_then(|t| self.target(t, &ptr(at, "count")));
            let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
            let value = self.req_str(m, at, "value");
            let equals = m
                .get("equals")
                .map(|e| self.expr(e, &ptr(at, "equals"), depth + 1));
            return Some(Expr::Count {
                count: count?,
                capability: capability?,
                value: value?,
                equals: flip(equals)?.map(Box::new),
            });
        }
        if has("names") {
            let m = self.obj(v, at, "names", &["names", "capability", "value", "equals"])?;
            let names = self
                .req(m, at, "names")
                .and_then(|t| self.target(t, &ptr(at, "names")));
            let capability = self.req_pat(m, at, "capability", is_capability, "a capability id");
            let value = self.req_str(m, at, "value");
            let equals = m
                .get("equals")
                .map(|e| self.expr(e, &ptr(at, "equals"), depth + 1));
            return Some(Expr::Names {
                names: names?,
                capability: capability?,
                value: value?,
                equals: flip(equals)?.map(Box::new),
            });
        }
        if has("history") {
            let m = self.obj(v, at, "history", &["history", "of", "over"])?;
            let stat = self.req_word(
                m,
                at,
                "history",
                &[
                    ("mean", Stat::Mean),
                    ("min", Stat::Min),
                    ("max", Stat::Max),
                    ("sum", Stat::Sum),
                    ("change", Stat::Change),
                    ("median", Stat::Median),
                    ("spread", Stat::Spread),
                ],
            );
            let of = self
                .req(m, at, "of")
                .and_then(|o| self.value_ref(o, &ptr(at, "of")));
            let over = self.req_pat(m, at, "over", is_duration, "a duration such as PT1H");
            return Some(Expr::History {
                history: stat?,
                of: of?,
                over: over?,
            });
        }
        if has("about") {
            let m = self.obj(v, at, "about", &["about", "of"])?;
            let about = self.req_word(
                m,
                at,
                "about",
                &[
                    ("unchanged_for", About::UnchangedFor),
                    ("quality", About::Quality),
                    ("observed_at", About::ObservedAt),
                ],
            );
            let of = self
                .req(m, at, "of")
                .and_then(|o| self.value_ref(o, &ptr(at, "of")));
            return Some(Expr::About {
                about: about?,
                of: of?,
            });
        }
        if has("op") {
            let m = self.obj(v, at, "an operation", &["op", "args"])?;
            let op = self.req_word(
                m,
                at,
                "op",
                &[
                    ("eq", Op::Eq),
                    ("ne", Op::Ne),
                    ("lt", Op::Lt),
                    ("le", Op::Le),
                    ("gt", Op::Gt),
                    ("ge", Op::Ge),
                    ("between", Op::Between),
                    ("and", Op::And),
                    ("or", Op::Or),
                    ("not", Op::Not),
                    ("add", Op::Add),
                    ("sub", Op::Sub),
                    ("mul", Op::Mul),
                    ("div", Op::Div),
                    ("min", Op::Min),
                    ("max", Op::Max),
                    ("abs", Op::Abs),
                    ("round", Op::Round),
                    ("clamp", Op::Clamp),
                    ("in", Op::In),
                    ("contains", Op::Contains),
                    ("starts_with", Op::StartsWith),
                    ("ends_with", Op::EndsWith),
                    ("lower", Op::Lower),
                    ("upper", Op::Upper),
                    ("length", Op::Length),
                    ("join", Op::Join),
                ],
            );
            let args = self
                .req(m, at, "args")
                .and_then(|a| self.expr_list(a, &ptr(at, "args"), 1, 10, depth));
            return Some(Expr::Op { op: op?, args: args? });
        }
        if has("fn") {
            let m = self.obj(v, at, "a function", &["fn", "args"])?;
            let func = self.req_word(
                m,
                at,
                "fn",
                &[
                    ("now", Func::Now),
                    ("today_at", Func::TodayAt),
                    ("is_weekday", Func::IsWeekday),
                    ("sun_is_up", Func::SunIsUp),
                    ("anyone_home", Func::AnyoneHome),
                    ("everyone_away", Func::EveryoneAway),
                    ("everyone_home", Func::EveryoneHome),
                    ("everyone_asleep", Func::EveryoneAsleep),
                    ("person_home", Func::PersonHome),
                    ("person_asleep", Func::PersonAsleep),
                    ("person_at", Func::PersonAt),
                    ("people_home", Func::PeopleHome),
                    ("visitors_home", Func::VisitorsHome),
                    ("on_holiday", Func::OnHoliday),
                    ("in_time_range", Func::InTimeRange),
                    ("random", Func::Random),
                    ("quiet_hours", Func::QuietHours),
                    ("home_mode", Func::HomeMode),
                    ("calendar_has", Func::CalendarHas),
                    ("next_event", Func::NextEvent),
                    ("events", Func::Events),
                    ("busy", Func::Busy),
                    ("free_between", Func::FreeBetween),
                    ("day_type", Func::DayType),
                    ("day_is", Func::DayIs),
                    ("is_workday", Func::IsWorkday),
                    ("public_holiday", Func::PublicHoliday),
                    ("school_day", Func::SchoolDay),
                    ("list_items", Func::ListItems),
                ],
            );
            let args = m
                .get("args")
                .map(|a| self.expr_list(a, &ptr(at, "args"), 0, 4, depth));
            return Some(Expr::Fn {
                func: func?,
                args: flip(args)?,
            });
        }
        if has("number") {
            let m = self.obj(v, at, "a number", &["number", "unit"])?;
            let n = m.get("number").and_then(Value::as_f64);
            if n.is_none() {
                self.bad(ptr(at, "number"), "must be a number");
            }
            let unit = self.opt_str(m, at, "unit");
            if m.contains_key("unit") && unit.is_none() {
                return None;
            }
            return Some(Expr::Number { number: n?, unit });
        }
        if m.len() != 1 {
            self.bad(at, "an expression node has one key that says what it is");
            return None;
        }
        let (k, x) = m.iter().next()?;
        let at_k = ptr(at, k);
        Some(match k.as_str() {
            "bool" => Expr::Bool {
                bool: self.boolean(x, &at_k)?,
            },
            "text" => {
                let s = self.string(x, &at_k);
                Expr::Text {
                    text: self.text_len(s, &at_k, 0, 500)?,
                }
            }
            "option" => Expr::Opt {
                option: self.string(x, &at_k)?,
            },
            "duration" => {
                let s = self.string(x, &at_k);
                Expr::Duration {
                    duration: self.checked(s, &at_k, is_duration, "a duration such as PT5M")?,
                }
            }
            "time_of_day" => {
                let s = self.string(x, &at_k);
                Expr::TimeOfDay {
                    time_of_day: self.checked(s, &at_k, is_time_of_day, "a time of day such as 22:30")?,
                }
            }
            "color" => Expr::Color {
                color: self.color(x, &at_k)?,
            },
            "person" => {
                let s = self.string(x, &at_k);
                Expr::Person {
                    person: self.checked(s, &at_k, is_person, "a person id")?,
                }
            }
            "place" => {
                let s = self.string(x, &at_k);
                Expr::Place {
                    place: self.checked(s, &at_k, is_presence_place, "the home's place or a zone's id")?,
                }
            }
            "list" => Expr::List {
                list: self.expr_list(x, &at_k, 0, 50, depth)?,
            },
            "value" => Expr::Value {
                value: self.value_ref(x, &at_k)?,
            },
            "var" => {
                let s = self.string(x, &at_k);
                Expr::Var {
                    var: self.checked(s, &at_k, is_var, "a variable name")?,
                }
            }
            "trigger" => Expr::Trigger {
                trigger: self.word(
                    x,
                    &at_k,
                    &[
                        ("id", Fact::Id),
                        ("at", Fact::At),
                        ("value", Fact::Value),
                        ("previous_value", Fact::PreviousValue),
                        ("event", Fact::Event),
                        ("person", Fact::Person),
                        ("device", Fact::Device),
                        ("item", Fact::Item),
                        ("text", Fact::Text),
                        ("conversation", Fact::Conversation),
                        ("event_id", Fact::EventId),
                        ("event_occurrence", Fact::EventOccurrence),
                        ("event_title", Fact::EventTitle),
                        ("event_starts", Fact::EventStarts),
                        ("event_ends", Fact::EventEnds),
                        ("event_all_day", Fact::EventAllDay),
                        ("event_place", Fact::EventPlace),
                        ("event_calendar", Fact::EventCalendar),
                        ("event_calendar_id", Fact::EventCalendarId),
                        ("event_people", Fact::EventPeople),
                        ("event_tags", Fact::EventTags),
                        ("event_busy", Fact::EventBusy),
                        ("event_kind", Fact::EventKind),
                        ("event_origin", Fact::EventOrigin),
                        ("event_lists", Fact::EventLists),
                    ],
                )?,
            },
            "calendars" => Expr::Calendars {
                calendars: self.calendar_ids(x, &at_k, 0)?,
            },
            "blank" => {
                let s = self.string(x, &at_k);
                Expr::Blank {
                    blank: self.checked(s, &at_k, is_var, "a blank id")?,
                }
            }
            other => {
                self.bad(&at_k, format!("`{other}` is not an expression node"));
                return None;
            }
        })
    }

    fn expr_list(&mut self, v: &Value, at: &str, min: usize, max: usize, depth: u32) -> Option<Vec<Expr>> {
        let a = self.array(v, at, min, max)?;
        let items: Vec<Option<Expr>> = a
            .iter()
            .enumerate()
            .map(|(i, x)| self.expr(x, &idx(at, i), depth + 1))
            .collect();
        items.into_iter().collect()
    }

    fn color(&mut self, v: &Value, at: &str) -> Option<Color> {
        let ok = v
            .as_object()
            .is_some_and(|m| m.len() == 1 && m.keys().all(|k| matches!(k.as_str(), "xy" | "hs" | "rgb")));
        let c: Option<Color> = if ok {
            serde_json::from_value(v.clone()).ok()
        } else {
            None
        };
        match c {
            Some(c) if c.is_valid() => Some(c),
            _ => {
                self.bad(at, "a colour is one of xy, hs or rgb (#rrggbb), in range");
                None
            }
        }
    }
}

/// `Some(Some(x))` / `None` → the inner option of a field that may be
/// absent: absent stays `Some(None)`, present and bad becomes `None`.
fn flip<T>(o: Option<Option<T>>) -> Option<Option<T>> {
    match o {
        None => Some(None),
        Some(Some(x)) => Some(Some(x)),
        Some(None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(is_duration("PT5M"));
        assert!(is_duration("P1DT2H"));
        assert!(is_duration("P1D"));
        assert!(is_duration("PT0.5S"));
        assert!(!is_duration("PT"));
        assert!(!is_duration("P"));
        assert!(!is_duration("PT1.5M"));
        assert!(!is_duration("PT1S5M"));
        assert!(!is_duration("P1W"));
        assert!(is_offset("-PT20M"));
        assert!(!is_offset("P1D"));
        assert_eq!(offset_ms("-PT20M"), Some(-20 * 60_000));
        assert!(is_time_of_day("07:30"));
        assert!(is_time_of_day("23:59:59"));
        assert!(!is_time_of_day("24:00"));
        assert!(!is_time_of_day("7:30"));
        assert!(is_webhook("w_abcdefghijklmnop"));
        assert!(!is_webhook("w_short"));
        assert!(is_capability("vendor.ikea.blind_tilt"));
        assert!(!is_capability("Vendor"));
    }

    #[test]
    fn figures_of_readings() {
        let r = [3.0, 1.0, 4.0, 1.0, 5.0, 9.0];
        assert_eq!(Stat::Mean.figure(&r), Some(23.0 / 6.0));
        assert_eq!(Stat::Min.figure(&r), Some(1.0));
        assert_eq!(Stat::Max.figure(&r), Some(9.0));
        assert_eq!(Stat::Sum.figure(&r), Some(23.0));
        assert_eq!(Stat::Change.figure(&r), Some(6.0));
        assert_eq!(Stat::Median.figure(&r), Some(3.5));
        assert_eq!(Stat::Median.figure(&[2.0, 7.0, 1.0]), Some(2.0));
        assert_eq!(
            Stat::Spread.figure(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]),
            Some(2.0)
        );
        assert_eq!(Stat::Spread.figure(&[5.0]), Some(0.0));
        assert_eq!(Stat::Median.figure(&[]), None);
    }
}
