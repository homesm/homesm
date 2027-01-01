//! The engine: holds every document, compiled into subscriptions and
//! timers, runs rules, routines and scenes, and keeps their traces.
//!
//! It does no I/O. The core calls an input method (`on_value`, `on_event`,
//! `tick`, …) whenever something happens, then takes what the engine asks
//! for with [`Engine::take_outputs`], and sleeps until [`Engine::next_wake`]
//! or the next input. Nothing polls: a value trigger is an entry in an
//! index, a time trigger one timer, and an expression is evaluated again
//! only when a value it reads changes or a moment it compares with comes.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use homesm_base::catalogue::Catalogue;
use homesm_base::time::{DAY, HOUR, SECOND, format_rfc3339, parse_time_of_day};
use homesm_base::{Cause, CauseBy, Data, Outcome, Quality, ids};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::calendar::Reader;
use crate::check::{self, MAX_COMMAND_TIMEOUT_MS, MAX_WAIT_MS, NEVER_RESTORED, RESTORABLE, Ty, var_type};
use crate::doc::{
    self, ActionDef, Do, Document, Expr, ModeKind, OnFailure, OnTimeout, Others, PresenceChange, PresenceSet,
    Recipients, RecipientsAll, Step, SystemKind, Target, TextPart, Trigger, ValueRef, When, Which, WhoAll,
};
use crate::eval::{Ctx, eval, eval_bool, resolve_parts};
use crate::timing;
use crate::value::{Facts, Val, display, equal, from_data, to_data, to_json, value_def};
use crate::{DocKind, Home, HomeMode, Occupancy, PersonInfo, Problem, ProblemCode, Role, SystemEvent};

mod ask_ai;
mod calendar;
mod chat;
mod next;
mod send_message;
mod told;
mod web_request;

pub use told::NotStarted;

pub use next::{
    BestOf, NEXT_MAX_HOURS, NEXT_MAX_MOMENTS, NextKind, NextRun, SKIP_WITHIN_MS, SKIPS_PER_HOME,
    SKIPS_PER_RULE, Skip, SkipRefused,
};

pub use chat::{
    Answerer, Heard, MESSAGE_LATE_MS, MarkKind, MessageIn, MessageKey, MessageMention, MessagePart,
    MessageReplyTo, MessageValue, PACE_CONVERSATION, PACE_EVERYONE, PACE_HOME, PACE_RULE, PACE_STARTS,
    PERSON_CAUSE_MARK, PartWords, RunPerson, STORE_BY_MS, STORE_LIMIT_MS, Stored, Taken, cause_has_person,
    lost_cause, run_of_cause,
};
use chat::{Carry, Mark, Pace, Started};

/// How long a command waits for its outcome when the step does not say.
const DEFAULT_COMMAND_TIMEOUT_MS: i64 = 10 * SECOND;
/// The engine waits this much longer than a command's timeout, so the
/// core's own `unknown`, with its evidence, arrives first.
const OUTCOME_GRACE_MS: i64 = SECOND;
/// Settings one `snapshot` keeps.
const SNAPSHOT_ITEMS: usize = 500;
/// A webhook's body is kept in the trace up to this size.
const WEBHOOK_BODY_TRACED: usize = 1024;
/// Timers handled in one `tick`, so that a fault cannot spin.
const TIMERS_PER_TICK: usize = 10_000;
/// The fact of a run a person started by hand, and of the runs it starts:
/// the home's quiet hours leave their commands as they are.
const BY_HAND: &str = "by_hand";
/// A dry run's pretended home mode, among its pretended values: a
/// [`Pretend`] with this capability and value, no device and no part, and
/// the mode as its text (`home_mode()` reads it).
pub const PRETEND_HOME_MODE: (&str, &str) = ("home_mode", "mode");

/// The engine's limits. Every queue and buffer it keeps is bounded by one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Documents of all types: 1,000.
    pub documents: usize,
    /// Runs in progress at once in the whole home: 200. A trigger beyond it
    /// is ignored, and its trace says why.
    pub runs: usize,
    /// Steps one evaluation of an expression may take (a node is one step,
    /// `count` one per part it looks at): 2,000.
    pub eval_budget: u32,
    /// Traces kept per document, newest first: 20.
    pub traces: usize,
    /// Steps recorded in one trace: 100; later ones are counted.
    pub trace_steps: usize,
    /// Steps one run may run: 10,000; then it ends as an error.
    pub steps_per_run: u32,
    /// Lists of steps running side by side in one run: 64.
    pub branches_per_run: usize,
    /// Outputs waiting for the core to take them: 10,000.
    pub outputs: usize,
    /// Notifications whose buttons run a routine, remembered: 256.
    pub notifications: usize,
    /// Ended runs remembered for loop protection: 256.
    pub ended_runs: usize,
    /// Rules and routines in one chain of causes: 8.
    pub chain: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            documents: 1000,
            runs: 200,
            eval_budget: 2000,
            traces: 20,
            trace_steps: 100,
            steps_per_run: 10_000,
            branches_per_run: 64,
            outputs: 10_000,
            notifications: 256,
            ended_runs: 256,
            chain: 8,
        }
    }
}

/// A button of a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyAction {
    /// The answer's id, or `routine.<id>` for a button that runs a routine.
    pub id: String,
    pub label: String,
    /// A page of the web UI the button opens as it answers (the core's own
    /// notifications: "Open the list").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// How long an arriving person has to confirm an unlock, a disarm or an
/// opening that a run started by their arrival would send.
pub const CONFIRM_MS: i64 = 2 * 60 * 1000;

/// The longest a `say` step waits for its outcomes: the core makes the
/// clip, sets the volume, plays it, waits for it to end and puts the
/// volume back within 5 minutes 30 seconds (`homesm-core`'s `speech.rs`).
pub const SAY_LIMIT_MS: i64 = 6 * 60 * 1000;

/// A change of presence, as the core tells the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum PresenceInput {
    /// A person arrived, left, fell asleep or woke up: at home, or with
    /// `zone`, arrived at or left one of the home's zones.
    Person {
        person: String,
        change: PresenceChange,
        zone: Option<String>,
        cause: Option<Cause>,
    },
    /// The household's occupancy changed, through a change of `person`'s
    /// (or the home being confirmed empty after the last one left).
    Household {
        from: Occupancy,
        to: Occupancy,
        person: Option<String>,
        change: PresenceChange,
        cause: Option<Cause>,
    },
    /// The home's mode changed (docs/contracts/api.md, "The home's mode").
    HomeMode {
        from: HomeMode,
        to: HomeMode,
        cause: Option<Cause>,
    },
    /// Something presence functions read changed (a holiday began or
    /// ended, a person's role or tracking): only read again.
    Other,
}

/// What the engine asks the core to do. Its `Debug` never writes a
/// person's words: the arguments a command names in `words`, and a
/// notification's or a saying's text that carries words, are the
/// placeholder; the core never logs an `Output` whole all the same.
#[derive(Clone, PartialEq)]
pub enum Output {
    /// Send a command. The core answers later with `on_command_outcome(op, ..)`,
    /// or `on_command_result` with what a confirmed one gave back.
    Command {
        op: String,
        device: String,
        part: String,
        capability: String,
        command: String,
        args: BTreeMap<String, Data>,
        timeout_ms: u64,
        /// By rule, routine or scene; `id` the document, `parent` the run.
        cause: Cause,
        /// The arriving person who must confirm it first, within
        /// [`CONFIRM_MS`]: it unlocks, disarms or opens, in a run that an
        /// arrival started.
        confirm: Option<String>,
        /// The home's quiet hours leave it as it is: a person started the
        /// run by hand, or a rule the run comes from ignores them
        /// ([`doc::Rule::ignores_quiet_hours`]).
        ignores_quiet_hours: bool,
        /// A person started the run by hand, or the run before it that
        /// started it: the command is the person's (Room Lighting holds
        /// for it).
        by_hand: bool,
        /// The person behind the run (docs/contracts/rules.md, "The person
        /// behind a run"), whom the core judges the command by; `None` when
        /// nobody stands behind it.
        person: Option<RunPerson>,
        /// The arguments whose value holds a person's words (only where a
        /// conversation allows passing on): the activity log writes the
        /// placeholder for them.
        words: Vec<String>,
    },
    /// Write a message as the home in a conversation of chat. The core
    /// answers with `on_message_stored(key, ..)`; then, while it waits,
    /// with `on_message_answer` for a button and `on_message` for a reply.
    Message {
        /// The run, the step and its pass: the same key is the same message.
        key: MessageKey,
        /// `home` for Family, else the `cv_` id.
        conversation: String,
        parts: Vec<MessagePart>,
        mention: Option<MessageMention>,
        reply_to: Option<MessageReplyTo>,
        /// The camera part (device, part) whose still follows the message.
        picture: Option<(String, String)>,
        /// Buttons, as a notification's: the answer's id or `routine.<id>`.
        actions: Vec<NotifyAction>,
        /// It alerts nobody.
        quiet: bool,
        /// The end of the wait for an answer, when the step waits.
        wait_until: Option<i64>,
        /// The writer and the message of the person's words it holds.
        source: Option<(String, String)>,
        cause: Cause,
        /// The core stores it only until this instant ([`STORE_BY_MS`]
        /// after the step handed it over); later it writes nothing, and a
        /// message is never stored for a step that already failed.
        store_by: i64,
    },
    /// The mark under a message said to the home: put out when the first
    /// run it started ends or first waits, at once when nothing took it or
    /// it came too late, and again when a command is left out later.
    MessageMark {
        message: String,
        conversation: String,
        mark: MarkKind,
        /// The rule whose run set it.
        rule: Option<String>,
    },
    /// A `send_message` no longer waits for an answer to its message (it
    /// was answered, ran out, was stopped): its buttons that answer are
    /// settled.
    MessageWaitOver { key: MessageKey },
    /// Keep the runs now ([`Engine::save_kept_runs`]): a run began to wait
    /// for an answer, a notification's or a message's, or such a run moved
    /// on or ended. The core has the copy on the disk before it
    /// acknowledges the answer that moved the run on.
    SaveRuns,
    /// Mark people as home, away, asleep or awake, as by hand.
    Presence {
        people: Vec<String>,
        set: PresenceSet,
        cause: Cause,
    },
    /// Set the home's mode, as by hand.
    SetHomeMode { mode: HomeMode, cause: Cause },
    /// Turn a rule on or off.
    SwitchRule { rule: String, on: bool, cause: Cause },
    /// Send a notification. The core answers a press with `on_answer(id, action)`.
    Notify {
        id: String,
        /// Person ids.
        to: Vec<String>,
        title: Option<String>,
        message: String,
        importance: String,
        actions: Vec<NotifyAction>,
        cause: Cause,
        /// The camera part (device, part) whose still picture goes with it.
        picture: Option<(String, String)>,
        /// The home's quiet hours leave its importance as it is.
        ignores_quiet_hours: bool,
        /// Its title or message holds a person's words (only where a
        /// conversation allows passing on): the activity log writes the
        /// placeholder for the command that tells an outside channel.
        words: bool,
        /// Whether its run waits for an answer to it ([`Output::NotifyWaitOver`]).
        waits: bool,
    },
    /// A `notify` no longer waits for an answer to its notification `id`: it
    /// was answered (`answer`, `dismissed` too), ran out, or its run ended.
    /// The core closes the copies nobody answered. Never for a notification
    /// without a `wait`.
    NotifyWaitOver { id: String, answer: Option<String> },
    /// Say a text on players. The core has the voice make the clip, then
    /// plays it on each player; it answers with `on_command_outcome` for
    /// `clip_op` once the clip is made (or not), and for each player's op
    /// once that player has played it and its volume is back.
    Say {
        clip_op: String,
        /// The part with `speech` (device, part).
        voice: (String, String),
        /// At most [`doc::MAX_SAY_TEXT`] characters.
        text: String,
        /// One of the voice's voices, instead of its own.
        voice_name: Option<String>,
        /// Each player: (op, device, part).
        players: Vec<(String, String, String)>,
        /// The volume in percent it is said at.
        volume: Option<f64>,
        cause: Cause,
        /// The person behind the run, whom the core judges each player by,
        /// as it judges a command (docs/contracts/rules.md, "The person
        /// behind a run"); `None` when nobody stands behind it.
        person: Option<RunPerson>,
        /// Its text holds a person's words (only where a conversation
        /// allows passing on): the activity log writes the placeholder.
        words: bool,
    },
    RunStarted {
        kind: DocKind,
        id: String,
        run: String,
        at: i64,
        dry: bool,
    },
    RunEnded {
        kind: DocKind,
        id: String,
        run: String,
        at: i64,
        /// `finished`, `finished_with_problems`, `stopped`, `error` or `ignored`.
        result: String,
    },
}

/// A text that holds a person's words, as `Debug` writes it.
struct Hidden(usize);

impl std::fmt::Debug for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::value::placeholder(self.0))
    }
}

/// A text as `Debug` writes it: the placeholder when it holds words.
fn shown_text<'a>(text: &'a str, words: bool) -> Box<dyn std::fmt::Debug + 'a> {
    if words {
        Box::new(Hidden(text.chars().count()))
    } else {
        Box::new(text)
    }
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
                // The arguments that hold words, as the placeholder.
                let shown: BTreeMap<&str, Box<dyn std::fmt::Debug + '_>> = args
                    .iter()
                    .map(|(k, v)| {
                        let b: Box<dyn std::fmt::Debug + '_> = if words.contains(k) {
                            let n = match v {
                                Data::Text(s) => s.chars().count(),
                                _ => 0,
                            };
                            Box::new(Hidden(n))
                        } else {
                            Box::new(v)
                        };
                        (k.as_str(), b)
                    })
                    .collect();
                f.debug_struct("Command")
                    .field("op", op)
                    .field("device", device)
                    .field("part", part)
                    .field("capability", capability)
                    .field("command", command)
                    .field("args", &shown)
                    .field("timeout_ms", timeout_ms)
                    .field("cause", cause)
                    .field("confirm", confirm)
                    .field("ignores_quiet_hours", ignores_quiet_hours)
                    .field("by_hand", by_hand)
                    .field("person", person)
                    .field("words", words)
                    .finish()
            }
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
            } => f
                .debug_struct("Message")
                .field("key", key)
                .field("conversation", conversation)
                // A person's words in it write themselves as the placeholder.
                .field("parts", parts)
                .field("mention", mention)
                .field("reply_to", reply_to)
                .field("picture", picture)
                .field("actions", actions)
                .field("quiet", quiet)
                .field("wait_until", wait_until)
                .field("source", source)
                .field("cause", cause)
                .field("store_by", store_by)
                .finish(),
            Output::MessageMark {
                message,
                conversation,
                mark,
                rule,
            } => f
                .debug_struct("MessageMark")
                .field("message", message)
                .field("conversation", conversation)
                .field("mark", mark)
                .field("rule", rule)
                .finish(),
            Output::MessageWaitOver { key } => f.debug_struct("MessageWaitOver").field("key", key).finish(),
            Output::SaveRuns => f.write_str("SaveRuns"),
            Output::Presence { people, set, cause } => f
                .debug_struct("Presence")
                .field("people", people)
                .field("set", set)
                .field("cause", cause)
                .finish(),
            Output::SetHomeMode { mode, cause } => f
                .debug_struct("SetHomeMode")
                .field("mode", mode)
                .field("cause", cause)
                .finish(),
            Output::SwitchRule { rule, on, cause } => f
                .debug_struct("SwitchRule")
                .field("rule", rule)
                .field("on", on)
                .field("cause", cause)
                .finish(),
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
                words,
                waits,
            } => f
                .debug_struct("Notify")
                .field("id", id)
                .field("to", to)
                .field("title", &title.as_deref().map(|t| shown_text(t, *words)))
                .field("message", &shown_text(message, *words))
                .field("importance", importance)
                .field("actions", actions)
                .field("cause", cause)
                .field("picture", picture)
                .field("ignores_quiet_hours", ignores_quiet_hours)
                .field("words", words)
                .field("waits", waits)
                .finish(),
            Output::NotifyWaitOver { id, answer } => f
                .debug_struct("NotifyWaitOver")
                .field("id", id)
                .field("answer", answer)
                .finish(),
            Output::Say {
                clip_op,
                voice,
                text,
                voice_name,
                players,
                volume,
                cause,
                person,
                words,
            } => f
                .debug_struct("Say")
                .field("clip_op", clip_op)
                .field("voice", voice)
                .field("text", &shown_text(text, *words))
                .field("voice_name", voice_name)
                .field("players", players)
                .field("volume", volume)
                .field("cause", cause)
                .field("person", person)
                .field("words", words)
                .finish(),
            Output::RunStarted {
                kind,
                id,
                run,
                at,
                dry,
            } => f
                .debug_struct("RunStarted")
                .field("kind", kind)
                .field("id", id)
                .field("run", run)
                .field("at", at)
                .field("dry", dry)
                .finish(),
            Output::RunEnded {
                kind,
                id,
                run,
                at,
                result,
            } => f
                .debug_struct("RunEnded")
                .field("kind", kind)
                .field("id", id)
                .field("run", run)
                .field("at", at)
                .field("result", result)
                .finish(),
        }
    }
}

/// A document checked again: its problems, whether it commands a protected
/// kind, whether it needs the internet, the linked homes it depends on.
type Rechecked = ((DocKind, String), Vec<Problem>, bool, bool, Vec<String>);

/// A document's state, as the API's `AutomationEntry.state`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryState {
    /// Runs in progress.
    pub running: u32,
    /// A rule made from a recipe that has changed since: `available` when it
    /// can be made again with its answers, `needs_answers` when the recipe
    /// asks for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_update: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    pub needs_internet: bool,
    /// The linked homes whose devices it names, itself or through the
    /// routines and scenes it runs, by the link's id. A rule does not start
    /// while one of them cannot be reached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    pub runs_on: String,
    /// `rules/<id>` and `routines/<id>` that use this routine or scene.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
    /// It no longer checks (a device it names was removed), and does not run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub broken: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
    /// It commands a device of a protected kind (a lock, an alarm, a garage
    /// door, a gate), itself or through a routine or scene it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub protected: bool,
}

mod rfc {
    use homesm_base::time::{format_rfc3339, parse_rfc3339};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(ms: &i64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_rfc3339(*ms))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        let s = String::deserialize(d)?;
        parse_rfc3339(&s).ok_or_else(|| serde::de::Error::custom("not an RFC 3339 time"))
    }
}

mod rfc_opt {
    use homesm_base::time::{format_rfc3339, parse_rfc3339};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(ms: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
        match ms {
            Some(ms) => s.serialize_str(&format_rfc3339(*ms)),
            None => s.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        match s {
            None => Ok(None),
            Some(s) => parse_rfc3339(&s)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom("not an RFC 3339 time")),
        }
    }
}

/// One run, as the API's `Trace`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    pub run: String,
    #[serde(with = "rfc")]
    pub started: i64,
    #[serde(with = "rfc_opt", default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    /// `running`, `finished`, `finished_with_problems`, `stopped`, `error`, `ignored`.
    pub result: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry: bool,
    /// A run of a replay against recorded history (`Engine::for_replay`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replay: bool,
    pub trigger: TraceTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<TraceCondition>,
    pub steps: Vec<TraceStep>,
    /// Who stopped it, when a person or another run did: `{by, id}` as a
    /// cause (a person, a rule, a routine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TraceTrigger {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub facts: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceCondition {
    /// `None` when the condition had no result (a value it needs had no reading).
    pub result: Option<bool>,
    /// Per JSON Pointer into the condition, the value each part had.
    pub values: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceStep {
    pub id: String,
    #[serde(with = "rfc")]
    pub started: i64,
    #[serde(with = "rfc_opt", default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// The API's `Operation`, for command, scene and restore steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A `parallel` step's paths, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<TracePath>,
    /// The conversation a `send_message` writes in, as a document names it
    /// (`home` for Family, else its `cv_` id), recorded as soon as the step
    /// knows it, so that what a trace hides of chat is judged by it whatever
    /// the document says later (docs/contracts/rules.md, "Traces"); none for
    /// any other step and for one that writes nowhere (`to: reply` in a run
    /// no message started).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

/// One path of a `parallel` step in a trace.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TracePath {
    /// What it was when the run went on: `done`, `stopped` (by the step), or
    /// `running` (it went on in the background). `None` when the run ended
    /// before it went on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_continue: Option<String>,
    /// How it ended: `done` or `stopped`; `None` while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(with = "rfc_opt", default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
}

/// What an engine follows now ([`Engine::watched`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watched {
    pub values: Vec<(String, String, String, String)>,
    pub capabilities: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// Inside

/// Where a list of steps is inside its document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Seg {
    Branch(u8),
    Else,
    Body,
    Par(u8),
    TimedOut,
    Remind,
    Failed,
}

type Path = Vec<(u16, Seg)>;

fn resolve<'d>(doc: &'d Document, path: &[(u16, Seg)]) -> Option<&'d [Step]> {
    let mut list = doc.steps();
    for (i, seg) in path {
        let step = list.get(*i as usize)?;
        list = match (&step.what, seg) {
            (Do::If { branches, .. }, Seg::Branch(b)) => &branches.get(*b as usize)?.then,
            (
                Do::If {
                    otherwise: Some(e), ..
                },
                Seg::Else,
            ) => e,
            (Do::Repeat { steps, .. }, Seg::Body) => steps,
            (Do::Parallel { branches, .. }, Seg::Par(b)) => branches.get(*b as usize)?,
            (
                Do::WaitUntil {
                    timed_out: Some(e), ..
                }
                | Do::WaitFor {
                    timed_out: Some(e), ..
                },
                Seg::TimedOut,
            ) => e,
            (
                Do::WaitUntil {
                    reminder: Some(r), ..
                }
                | Do::WaitFor {
                    reminder: Some(r), ..
                },
                Seg::Remind,
            ) => &r.steps,
            (
                Do::Command { failed: Some(e), .. }
                | Do::AskAi { failed: Some(e), .. }
                | Do::WebRequest { failed: Some(e), .. }
                | Do::SendMessage { failed: Some(e), .. }
                | Do::Say { failed: Some(e), .. },
                Seg::Failed,
            ) => e,
            _ => return None,
        };
    }
    Some(list)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rep {
    iter: u32,
    limit: u32,
    max_hit: bool,
    /// When its time limit runs out, and whether the run stops then.
    #[serde(default)]
    deadline: Option<i64>,
    #[serde(default)]
    stop_late: bool,
    items: Option<Vec<Val>>,
    var: Option<String>,
    trace: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Frame {
    path: Path,
    idx: usize,
    rep: Option<Rep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpState {
    op: String,
    device: String,
    part: String,
    capability: String,
    command: String,
    outcome: Option<Outcome>,
    evidence: Option<String>,
    /// How the home's quiet hours changed it on its way out (the API's
    /// `Operation.quiet_hours`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quiet_hours: Option<Value>,
    /// An AI model's answer, the result of `language_model.ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    /// The command another try sends, where it is not this one
    /// ([`meant`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repeat: Option<String>,
}

/// A part a command is sent to again, and the command it gets: one whose
/// outcome was failed or unknown (rules.md, "A failed or unknown command").
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Again {
    device: String,
    part: String,
    command: String,
}

/// What a `toggle` sent to a part now means, for another try of it: a part
/// that switched and was not heard would be switched back by a second
/// toggle. `None` for any other command, which is sent again as it is.
fn meant(home: &dyn Home, c: &Cmd) -> Option<String> {
    if (c.capability.as_str(), c.command.as_str()) != ("onoff", "toggle") {
        return None;
    }
    let on = home
        .value(&c.device, &c.part, "onoff", "on")
        .is_some_and(|v| v.data == Data::Bool(true));
    Some(if on { "turn_off" } else { "turn_on" }.to_owned())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Wait {
    Ready,
    Delay {
        until: i64,
        trace: Option<usize>,
    },
    Until {
        timeout_at: i64,
        stop: bool,
        hold: i64,
        held_since: Option<i64>,
        boundary: Option<i64>,
        trace: Option<usize>,
        /// When the reminder runs, while it still waits.
        #[serde(default)]
        remind_at: Option<i64>,
    },
    For {
        timeout_at: i64,
        stop: bool,
        last: Option<bool>,
        pending: Option<Box<(i64, Facts)>>,
        next_at: Option<i64>,
        boundary: Option<i64>,
        trace: Option<usize>,
        #[serde(default)]
        remind_at: Option<i64>,
    },
    Outcome {
        ops: Vec<OpState>,
        started: i64,
        deadline: i64,
        stop: bool,
        group: bool,
        op_id: String,
        trace: Option<usize>,
        #[serde(default)]
        attempt: u8,
    },
    /// A command that did not succeed, until it is sent again (its try `attempt`).
    Retry {
        until: i64,
        attempt: u8,
        trace: Option<usize>,
    },
    Answer {
        notification: String,
        until: i64,
        var: Option<String>,
        trace: Option<usize>,
    },
    /// A `parallel` step, until enough of its paths are done.
    Children {
        /// Paths still to be done before the run goes on.
        remaining: u16,
        trace: Option<usize>,
        /// This run of the step, as its paths' [`Lane::of`]; 0 in a run kept
        /// before paths could go on early, whose paths have no lane.
        #[serde(default)]
        of: u32,
        /// Stop the paths still running when the run goes on.
        #[serde(default)]
        stop: bool,
    },
    Routine {
        child: Option<String>,
        stop: bool,
        trace: Option<usize>,
    },
    /// A `send_message`: until chat says it stored the message (`stored`
    /// false, `until` the store's limit), then until its answer (`until`
    /// the wait's end). Found by its key, not by a map held in memory.
    Message {
        key: MessageKey,
        conversation: String,
        stored: bool,
        until: i64,
        /// The end of the wait once stored; `None` when it does not wait.
        wait_until: Option<i64>,
        /// It asked for a wait, and nobody whose answer counts is a member.
        #[serde(default)]
        nobody: bool,
        trace: Option<usize>,
        /// When it was counted in the pace of the home's messages, which
        /// gets it back when chat stores nothing for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paced: Option<chat::Paced>,
    },
}

/// Whether a kept run that leaves this wait is kept again at once
/// (`Output::SaveRuns`): a wait for an answer (a notification's, a
/// message's), a delay or a `wait_for`, which a power cut must not bring
/// back once left.
fn leaves_kept(w: &Wait) -> bool {
    match w {
        Wait::Answer { .. } | Wait::Delay { .. } | Wait::For { .. } => true,
        Wait::Message {
            stored, wait_until, ..
        } => *stored && wait_until.is_some(),
        _ => false,
    }
}

impl Wait {
    fn trace(&self) -> Option<usize> {
        match self {
            Wait::Ready => None,
            Wait::Delay { trace, .. }
            | Wait::Until { trace, .. }
            | Wait::For { trace, .. }
            | Wait::Outcome { trace, .. }
            | Wait::Retry { trace, .. }
            | Wait::Answer { trace, .. }
            | Wait::Children { trace, .. }
            | Wait::Message { trace, .. }
            | Wait::Routine { trace, .. } => *trace,
        }
    }
    fn times(&self) -> Vec<i64> {
        match self {
            Wait::Delay { until, .. } => vec![*until],
            Wait::Until {
                timeout_at,
                hold,
                held_since,
                boundary,
                remind_at,
                ..
            } => [
                Some(*timeout_at),
                held_since.map(|s| s + hold),
                *boundary,
                *remind_at,
            ]
            .into_iter()
            .flatten()
            .collect(),
            Wait::For {
                timeout_at,
                pending,
                next_at,
                boundary,
                remind_at,
                ..
            } => [
                Some(*timeout_at),
                pending.as_ref().map(|p| p.0),
                *next_at,
                *boundary,
                *remind_at,
            ]
            .into_iter()
            .flatten()
            .collect(),
            Wait::Outcome { deadline, .. } => vec![*deadline],
            Wait::Retry { until, .. } => vec![*until],
            Wait::Answer { until, .. } | Wait::Message { until, .. } => vec![*until],
            _ => Vec::new(),
        }
    }
}

/// A list of steps of a run that runs side by side with the others.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Fiber {
    stack: Vec<Frame>,
    wait: Wait,
    /// The try of the command it is on: 0 for the first, then 1, 2, … when it is sent again.
    #[serde(default)]
    attempt: u8,
    /// The parts that try goes to; none for the first, which goes to every
    /// part of the command's target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    again: Vec<Again>,
    /// The fiber whose `parallel` step started it.
    parent: Option<u16>,
    done: bool,
    /// Which path of that step it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lane: Option<Lane>,
}

/// A path of a `parallel` step.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Lane {
    /// The run of the step it belongs to: the run's count of steps when the
    /// step started, which no other step of the run has.
    of: u32,
    /// Its place among the step's paths, from 0.
    n: u8,
    /// The step's place in the trace.
    trace: Option<usize>,
}

/// A value a dry run reads as if a device reported it ("for this try, the
/// motion sensor says occupied").
#[derive(Debug, Clone, PartialEq)]
pub struct Pretend {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
    pub data: Data,
}

impl Pretend {
    /// A dry run's pretended home mode ([`PRETEND_HOME_MODE`]).
    pub fn home_mode(mode: HomeMode) -> Pretend {
        Pretend {
            device: String::new(),
            part: String::new(),
            capability: PRETEND_HOME_MODE.0.into(),
            value: PRETEND_HOME_MODE.1.into(),
            data: Data::Text(mode.as_str().into()),
        }
    }
}

/// How a step ends in a dry run, pretended ("for this try, the lamp fails").
#[derive(Debug, Clone, PartialEq)]
pub enum StepPretend {
    /// A command fails: its "if it fails" steps run (tries again are skipped).
    Failed,
    /// A wait runs out of time: its "not in time" steps run.
    TimedOut,
    /// A wait waits long enough to remind: its reminder's steps run beside it.
    Reminded,
    /// A notification or a `send_message` is answered with this button's answer.
    Answer(String),
    /// A `send_message` is answered with this answer by this person.
    AnswerBy(String, String),
    /// A `send_message` is replied to in words.
    Replied(String),
}

/// A step's pretended outcome, by its id.
#[derive(Debug, Clone, PartialEq)]
pub struct PretendStep {
    pub step: String,
    pub outcome: StepPretend,
}

/// The home as a dry run with pretended values sees it.
struct PretendHome<'a> {
    home: &'a dyn Home,
    values: &'a BTreeMap<String, Data>,
    now: i64,
}

impl Home for PretendHome<'_> {
    fn device(&self, id: &str) -> Option<crate::DeviceInfo> {
        self.home.device(id)
    }
    fn device_ids(&self) -> Vec<String> {
        self.home.device_ids()
    }
    fn place(&self, id: &str) -> Option<crate::PlaceInfo> {
        self.home.place(id)
    }
    fn place_contains(&self, outer: &str, inner: &str) -> bool {
        self.home.place_contains(outer, inner)
    }
    fn value(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<crate::Current> {
        match self.values.get(&vkey(device, part, capability, value)) {
            Some(data) => Some(crate::Current {
                data: data.clone(),
                quality: Quality::Fresh,
                at: self.now,
                since: self.now,
            }),
            None => self.home.value(device, part, capability, value),
        }
    }
    fn history(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        stat: crate::Stat,
        from: i64,
        to: i64,
    ) -> Option<f64> {
        self.home.history(device, part, capability, value, stat, from, to)
    }
    fn person(&self, id: &str) -> Option<PersonInfo> {
        self.home.person(id)
    }
    fn person_ids(&self) -> Vec<String> {
        self.home.person_ids()
    }
    /// The home's household, with the home mode the run pretends.
    fn household(&self) -> crate::Household {
        let mut h = self.home.household();
        let key = vkey("", "", PRETEND_HOME_MODE.0, PRETEND_HOME_MODE.1);
        if let Some(Data::Text(m)) = self.values.get(&key)
            && let Some(m) = HomeMode::parse(m)
        {
            // Holiday is the holiday: pretending one pretends both.
            h.home_mode = m;
            h.on_holiday = m == HomeMode::Holiday;
        }
        h
    }
    fn time_zone(&self) -> homesm_base::tz::TimeZone {
        self.home.time_zone()
    }
    fn location(&self) -> Option<(f64, f64)> {
        self.home.location()
    }
    fn needs_internet(&self, device: &str) -> bool {
        self.home.needs_internet(device)
    }
    fn other_home(&self, device: &str) -> Option<String> {
        self.home.other_home(device)
    }
    fn other_home_state(&self, link: &str) -> Option<(bool, String)> {
        self.home.other_home_state(link)
    }
    fn quiet_hours(&self) -> Option<crate::QuietHours> {
        self.home.quiet_hours()
    }
    fn zone(&self, id: &str) -> Option<String> {
        self.home.zone(id)
    }
    fn chat_on(&self) -> bool {
        self.home.chat_on()
    }
    fn conversation(&self, id: &str) -> Option<crate::ConversationInfo> {
        self.home.conversation(id)
    }
    fn people_group(&self, id: &str) -> Option<crate::PeopleGroup> {
        self.home.people_group(id)
    }
    fn saver_may(&self, kind: DocKind, id: &str, conversation: &str) -> bool {
        self.home.saver_may(kind, id, conversation)
    }
    fn calendar_items(
        &self,
        reader: &Reader,
        calendars: &[String],
        from: i64,
        to: i64,
    ) -> Vec<crate::CalItem> {
        self.home.calendar_items(reader, calendars, from, to)
    }
    fn calendar_item(&self, reader: &Reader, calendar: &str, occurrence: &str) -> Option<crate::CalItem> {
        self.home.calendar_item(reader, calendar, occurrence)
    }
    fn calendar_info(&self, reader: &Reader, calendar: &str) -> Option<crate::CalInfo> {
        self.home.calendar_info(reader, calendar)
    }
    fn calendars(&self, reader: &Reader) -> Vec<crate::CalInfo> {
        self.home.calendars(reader)
    }
    fn day_types(&self, reader: &Reader, day: i64, person: Option<&str>) -> Vec<crate::DayType> {
        self.home.day_types(reader, day, person)
    }
}

#[derive(Debug, Clone)]
struct Run {
    id: String,
    kind: DocKind,
    doc_id: String,
    doc: Arc<Document>,
    dry: bool,
    /// Values a dry run reads as if devices reported them.
    pretend: BTreeMap<String, Data>,
    /// How steps of a dry run end, pretended, by step id.
    pretend_steps: BTreeMap<String, StepPretend>,
    lineage: Vec<String>,
    vars: BTreeMap<String, Val>,
    facts: Facts,
    fibers: Vec<Fiber>,
    steps_run: u32,
    trace: Trace,
    problems: bool,
    parent: Option<(String, u16)>,
    children: Vec<String>,
    untraced: u32,
    /// Set when a routine it waited for did not finish and `on_failure` is `stop`.
    stop_after: Option<String>,
    /// The person behind it, from then on.
    behind: Option<RunPerson>,
    /// The mark it sets under the message that started it.
    mark: Option<Mark>,
    /// The message that started it.
    message: Option<Started>,
    /// The key of the latest message each `send_message` step wrote. These
    /// three hold at most one entry for each `send_message` step of the
    /// document, which is at most 64 KiB.
    sent: BTreeMap<String, MessageKey>,
    /// How many times each `send_message` step ran: its pass.
    passes: BTreeMap<String, u32>,
    /// A `send_message` a restart runs again with the pass it had.
    redo: BTreeMap<String, u32>,
    /// It waited for an answer, a notification's or a message's: it is in
    /// the copy of the runs kept at once ([`Engine::save_kept_runs`]), which
    /// follows it from then on.
    kept: bool,
    /// Who it reads calendars as: its rule's saver.
    reader: Reader,
    /// Calendar text it read, which its trace's notes never hold.
    cal_texts: Vec<String>,
    /// The calendar texts it read with their calendars, for the check
    /// against sending them where someone may not see them.
    cal_reads: Vec<crate::calendar::CalRead>,
    /// What it read of calendars since a step that sends text began
    /// working its texts out.
    step_reads: Vec<crate::calendar::CalRead>,
    /// What `list_items()` read of lists, with the texts it gave.
    list_reads: Vec<crate::calendar::ListRead>,
    /// What `list_items()` read since a step that sends text began working
    /// its texts out.
    step_lists: Vec<crate::calendar::ListRead>,
    /// The messages its waits took as their answers, by id, the newest
    /// last: at most [`chat::MAX_TOOK`]. One that chat hands over again
    /// after a power cut is heard no more ([`Engine::on_message`]).
    took: Vec<String>,
}

impl Run {
    /// The cause of what the run does now: the document, and the run's id,
    /// with [`PERSON_CAUSE_MARK`] while a person stands behind it.
    fn cause(&self) -> Cause {
        let by = match self.kind {
            DocKind::Rule => CauseBy::Rule,
            DocKind::Routine => CauseBy::Routine,
            _ => CauseBy::Scene,
        };
        let parent = chat::cause_id(&self.id, self.behind.is_some());
        Cause::new(by, self.doc_id.clone()).with_parent(Some(parent))
    }
    fn top(&self, fi: u16) -> Option<(&Step, &Frame)> {
        let frame = self.fibers.get(fi as usize)?.stack.last()?;
        let list = resolve(&self.doc, &frame.path)?;
        Some((list.get(frame.idx)?, frame))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Queued {
    run_id: String,
    facts: Facts,
    lineage: Vec<String>,
    condition: Option<TraceCondition>,
    args: BTreeMap<String, Val>,
    parent: Option<(String, u16)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    behind: Option<RunPerson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<Mark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<Started>,
}

impl Queued {
    fn carry(&self) -> Carry {
        Carry {
            behind: self.behind.clone(),
            resolved: true,
            mark: self.mark.clone(),
            message: self.message.clone(),
        }
    }
}

/// A run as it is kept across a restart of the core.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedRun {
    id: String,
    kind: DocKind,
    doc_id: String,
    /// The version of the document it ran.
    doc_hash: u64,
    lineage: Vec<String>,
    vars: BTreeMap<String, Val>,
    facts: Facts,
    fibers: Vec<Fiber>,
    steps_run: u32,
    trace: Trace,
    problems: bool,
    parent: Option<(String, u16)>,
    children: Vec<String>,
    untraced: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    behind: Option<RunPerson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<Mark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<Started>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sent: BTreeMap<String, MessageKey>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    passes: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kept: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    took: Vec<String>,
}

/// An ended run as loop protection and the person behind a run remember it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Ended {
    id: String,
    lineage: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    behind: Option<RunPerson>,
    /// The mark it set under the message that started it, so that a
    /// command left out after it ended still turns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<Mark>,
    /// The messages its waits took ([`Run::took`]), so that one chat hands
    /// over again after a power cut is heard no more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    took: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedQueue {
    kind: DocKind,
    id: String,
    doc_hash: u64,
    runs: Vec<Queued>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    format: u32,
    runs: Vec<SavedRun>,
    queued: Vec<SavedQueue>,
    /// The ring of ended runs, so that a rule a change of one starts after
    /// a restart still finds the person behind it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ended: Vec<Ended>,
}

/// A counting `for` whose cause names a run with a person: the document,
/// the trigger, the part of a group's trigger, the cause.
type PendingAt = ((DocKind, String), usize, Option<String>, Cause);

/// Whether `new` is the rule `old` with at most its `enabled` and
/// `archived` changed.
fn only_switched(old: &Document, new: &Document) -> bool {
    let (Document::Rule(_), Document::Rule(_)) = (old, new) else {
        return false;
    };
    let strip = |d: &Document| {
        let mut v = serde_json::to_value(d).ok()?;
        let m = v.as_object_mut()?;
        m.remove("enabled");
        m.remove("archived");
        Some(v)
    };
    match (strip(old), strip(new)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// A fingerprint of a document's content (FNV-1a of its JSON).
fn doc_hash(doc: &Document) -> u64 {
    serde_json::to_string(doc)
        .unwrap_or_default()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
        })
}

/// The next hour (or hours in a row) a `best_hours` trigger chose.
#[derive(Debug, Clone, Copy)]
struct BestPick {
    start: i64,
    end: i64,
    /// The forecast's value, the mean over a run of hours.
    mean: f64,
    unit: crate::value::Unit,
    /// The end of the stretch of the day it was chosen in.
    period_end: i64,
}

/// What a `best_hours` trigger chose in one stretch of the day: each hour
/// (or the one window of hours in a row) still to fire, the earliest first,
/// with its value (the mean over a window).
#[derive(Debug, Clone)]
struct BestChoice {
    picks: Vec<(i64, f64)>,
    /// The hours each pick lasts: 1, or `hours` in a row.
    hours: i64,
    unit: crate::value::Unit,
    /// The end of the stretch.
    period_end: i64,
}

#[derive(Debug, Clone)]
struct Pending {
    at: i64,
    facts: Facts,
    cause: Option<Cause>,
    /// The person behind the run its cause names, worked out when the
    /// change arrived ([`Engine::person_of_cause`]) and kept with the
    /// count, so that a long `for` does not depend on the ring of ended
    /// runs.
    behind: Option<RunPerson>,
}

#[derive(Debug, Clone, Default)]
struct TrigState {
    /// `becomes_true`: the last result that was known.
    last: Option<bool>,
    /// A `for` that is counting.
    pending: Option<Pending>,
    /// A group's `for`s that are counting, one per part ("device\u{1f}part").
    parts: BTreeMap<String, Pending>,
    /// `best_hours`: the starts of the hours (or the window) it fired for, so
    /// a stretch of the day counts them once, however the forecast changes.
    best_fired: Vec<i64>,
    /// A time or sun trigger's next moment.
    next_at: Option<i64>,
    /// When a `becomes_true` must be evaluated again.
    boundary: Option<i64>,
}

#[derive(Debug, Default)]
struct Entry {
    doc: Option<Arc<Document>>,
    /// A stored document that cannot be read (a newer format).
    raw: Option<Value>,
    problems: Vec<Problem>,
    traces: VecDeque<Trace>,
    last_run: Option<i64>,
    last_result: Option<String>,
    queue: VecDeque<Queued>,
    trig: Vec<TrigState>,
    /// Its own commands go to a protected kind.
    protected: bool,
    /// It names a device whose values come from the internet.
    internet: bool,
    /// The linked homes whose devices it names itself.
    homes: Vec<String>,
    /// What Rule health shows of chat a run met lately (`not_member`,
    /// `limit_reached`) and when, until the document is saved again.
    chat_issue: Option<(&'static str, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sub {
    Trig(String, u8),
    Run(u64, u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    Value(String),
    Cap(String),
    Presence,
    Event(String),
    AnyEvent,
    PresenceTrig,
    System,
    Webhook(String),
    /// A chat message the home hears.
    Message,
    /// Calendar triggers, and expressions that read calendars or day types.
    Calendars,
}

#[derive(Debug, Default)]
struct Index {
    values: HashMap<String, Vec<Sub>>,
    caps: HashMap<String, Vec<Sub>>,
    presence: Vec<Sub>,
    events: HashMap<String, Vec<Sub>>,
    any_events: Vec<Sub>,
    presence_trigs: Vec<Sub>,
    system: Vec<Sub>,
    webhooks: HashMap<String, Vec<Sub>>,
    messages: Vec<Sub>,
    calendars: Vec<Sub>,
}

impl Index {
    fn list(&mut self, k: &Key) -> &mut Vec<Sub> {
        match k {
            Key::Value(s) => self.values.entry(s.clone()).or_default(),
            Key::Cap(s) => self.caps.entry(s.clone()).or_default(),
            Key::Event(s) => self.events.entry(s.clone()).or_default(),
            Key::Webhook(s) => self.webhooks.entry(s.clone()).or_default(),
            Key::Presence => &mut self.presence,
            Key::AnyEvent => &mut self.any_events,
            Key::PresenceTrig => &mut self.presence_trigs,
            Key::System => &mut self.system,
            Key::Message => &mut self.messages,
            Key::Calendars => &mut self.calendars,
        }
    }
    fn add(&mut self, k: &Key, s: Sub) {
        let l = self.list(k);
        if !l.contains(&s) {
            l.push(s);
        }
    }
    fn remove(&mut self, k: &Key, s: &Sub) {
        self.list(k).retain(|x| x != s);
        let empty = |m: &mut HashMap<String, Vec<Sub>>, key: &str| {
            if m.get(key).is_some_and(Vec::is_empty) {
                m.remove(key);
            }
        };
        match k {
            Key::Value(x) => empty(&mut self.values, x),
            Key::Cap(x) => empty(&mut self.caps, x),
            Key::Event(x) => empty(&mut self.events, x),
            Key::Webhook(x) => empty(&mut self.webhooks, x),
            _ => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Timer {
    Trig(String, u8),
    Run(u64, u16),
}

type TimerKey = (i64, u64);

fn vkey(d: &str, p: &str, c: &str, v: &str) -> String {
    format!("{d}\u{1f}{p}\u{1f}{c}\u{1f}{v}")
}
fn ckey(c: &str, v: &str) -> String {
    format!("{c}\u{1f}{v}")
}

/// The index keys an expression reads.
fn expr_keys(e: &Expr) -> Vec<Key> {
    let mut keys = Vec::new();
    e.visit(&mut |n| {
        let k = match n {
            Expr::Value {
                value:
                    ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    },
            }
            | Expr::About {
                of:
                    ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    },
                ..
            }
            | Expr::History {
                of:
                    ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    },
                ..
            } => Some(Key::Value(vkey(device, part, capability, value))),
            Expr::Count {
                capability, value, ..
            }
            | Expr::Names {
                capability, value, ..
            } => Some(Key::Cap(ckey(capability, value))),
            Expr::Fn {
                func:
                    doc::Func::AnyoneHome
                    | doc::Func::EveryoneAway
                    | doc::Func::EveryoneHome
                    | doc::Func::EveryoneAsleep
                    | doc::Func::PersonHome
                    | doc::Func::PersonAsleep
                    | doc::Func::PersonAt
                    | doc::Func::PeopleHome
                    | doc::Func::VisitorsHome
                    | doc::Func::OnHoliday
                    | doc::Func::HomeMode,
                ..
            } => Some(Key::Presence),
            Expr::Fn { func, .. } if func.of_calendar() => Some(Key::Calendars),
            _ => None,
        };
        if let Some(k) = k
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    });
    keys
}

/// Whether an expression reads the run variable `var`.
fn reads_var(e: &Expr, var: &str) -> bool {
    let mut found = false;
    e.visit(&mut |n| {
        if let Expr::Var { var: v } = n
            && v == var
        {
            found = true;
        }
    });
    found
}

/// The index keys a trigger listens on.
fn trigger_keys(w: &When) -> Vec<Key> {
    match w {
        When::ValueChanges {
            value:
                ValueRef::Ref {
                    device,
                    part,
                    capability,
                    value,
                },
            ..
        } => vec![Key::Value(vkey(device, part, capability, value))],
        When::ValueChanges {
            value: ValueRef::Group {
                capability, value, ..
            },
            ..
        } => vec![Key::Cap(ckey(capability, value))],
        When::BecomesTrue { expr, .. } => expr_keys(expr),
        When::BestHours {
            capability, value, ..
        } => vec![Key::Cap(ckey(capability, value))],
        When::Event {
            target: Target::Part { device, part },
            capability,
            event,
            ..
        } => vec![Key::Event(vkey(device, part, capability, event))],
        When::Event { .. } => vec![Key::AnyEvent],
        When::Presence { .. } | When::HomeMode { .. } => vec![Key::PresenceTrig],
        When::Calendar(_) => vec![Key::Calendars],
        When::System { .. } => vec![Key::System],
        When::Webhook { webhook } => vec![Key::Webhook(webhook.clone())],
        When::Message { .. } => vec![Key::Message],
        // At the time a value holds: armed again when it changes.
        When::Time {
            at:
                doc::TimeAt::Value(ValueRef::Ref {
                    device,
                    part,
                    capability,
                    value,
                }),
            ..
        } => vec![Key::Value(vkey(device, part, capability, value))],
        _ => Vec::new(),
    }
}

fn worse(a: Outcome, b: Outcome) -> Outcome {
    let rank = |o: Outcome| match o {
        Outcome::Confirmed => 0,
        Outcome::Sent => 1,
        Outcome::Stored => 2,
        Outcome::Unknown => 3,
        Outcome::Failed => 4,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn args_text(args: &BTreeMap<String, Data>) -> String {
    args.iter()
        .map(|(k, v)| format!("{k}: {}", serde_json::to_string(v).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join(", ")
}

struct Cmd {
    device: String,
    part: String,
    capability: String,
    command: String,
    args: BTreeMap<String, Data>,
    /// The arguments that hold a person's words.
    words: Vec<String>,
}

enum Flow {
    Next,
    Pushed,
    Wait,
    Ended,
}

enum Start {
    Started(String),
    Queued(String),
    Ignored(String),
}

/// What a value change means for a `value_changes` trigger.
enum Change {
    /// The same value reported again.
    Same,
    /// A change that does not fire; a `for` that was counting stops.
    Cancel,
    Fire(Box<Facts>),
}

/// Every document, compiled; runs in progress; traces.
pub struct Engine {
    limits: Limits,
    docs: BTreeMap<(DocKind, String), Entry>,
    runs: BTreeMap<u64, Run>,
    run_ids: HashMap<String, u64>,
    next_key: u64,
    index: Index,
    trig_keys: HashMap<(String, u8), Vec<Key>>,
    run_keys: HashMap<(u64, u16), Vec<Key>>,
    timers: BTreeMap<TimerKey, Timer>,
    timer_seq: u64,
    trig_timers: HashMap<(String, u8), Vec<TimerKey>>,
    run_timers: HashMap<(u64, u16), Vec<TimerKey>>,
    ops: HashMap<String, (u64, u16)>,
    answers: HashMap<String, (u64, u16)>,
    buttons: VecDeque<(String, Vec<(String, String)>)>,
    ended: VecDeque<Ended>,
    ready: VecDeque<(u64, u16)>,
    /// The pace of the home's messages and of rules started by messages.
    pace: Pace,
    outputs: Vec<Output>,
    rng: u64,
    /// The latest time an input brought, for `remove`, which has none.
    last_now: i64,
    /// While the home's rules are paused: why. No rule starts, and a
    /// trigger leaves a trace that says so; routines and scenes run.
    paused: Option<String>,
    /// While a demo's home is made ([`Engine::set_held`]).
    held: bool,
    /// A replay against recorded history: nothing is sent.
    replay: bool,
    /// Calendars in rules (`engine/calendar.rs`).
    cal: calendar::CalState,
    /// The runs people left out by hand (`engine/next.rs`).
    skips: next::Skips,
    /// Moves whenever what the coming runs read changes (`engine/next.rs`).
    plan_gen: u64,
}

impl Engine {
    pub fn new(limits: Limits) -> Engine {
        let seed = ids::random(13).bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
        });
        Engine {
            limits,
            docs: BTreeMap::new(),
            runs: BTreeMap::new(),
            run_ids: HashMap::new(),
            next_key: 1,
            index: Index::default(),
            trig_keys: HashMap::new(),
            run_keys: HashMap::new(),
            timers: BTreeMap::new(),
            timer_seq: 0,
            trig_timers: HashMap::new(),
            run_timers: HashMap::new(),
            ops: HashMap::new(),
            answers: HashMap::new(),
            buttons: VecDeque::new(),
            ended: VecDeque::new(),
            ready: VecDeque::new(),
            pace: Pace::default(),
            outputs: Vec::new(),
            rng: seed | 1,
            last_now: 0,
            paused: None,
            held: false,
            replay: false,
            cal: calendar::CalState::default(),
            skips: next::Skips::default(),
            plan_gen: 0,
        }
    }

    /// An engine for a replay against recorded history (rules.md,
    /// "Replay"). Runs follow their modes, waits and delays as live ones do,
    /// in the time the inputs bring; commands and notifications are not
    /// asked for: each such step ends `dry` with what it would have sent.
    pub fn for_replay(limits: Limits) -> Engine {
        let mut e = Engine::new(limits);
        e.replay = true;
        e
    }

    /// What the engine follows now: values by `(device, part, capability,
    /// value)`, and `(capability, value)` on every part that has it. A
    /// replay reads these from history; they change as runs start waiting.
    pub fn watched(&self) -> Watched {
        let split = |k: &String| k.split('').map(str::to_owned).collect::<Vec<_>>();
        Watched {
            values: self
                .index
                .values
                .keys()
                .filter_map(|k| match split(k).as_slice() {
                    [d, p, c, v] => Some((d.clone(), p.clone(), c.clone(), v.clone())),
                    _ => None,
                })
                .collect(),
            capabilities: self
                .index
                .caps
                .keys()
                .filter_map(|k| match split(k).as_slice() {
                    [c, v] => Some((c.clone(), v.clone())),
                    _ => None,
                })
                .collect(),
        }
    }

    /// Takes the traces of a document's ended runs, oldest first. Running
    /// ones stay; `traces` gives them.
    pub fn take_traces(&mut self, kind: DocKind, id: &str) -> Vec<Trace> {
        match self.docs.get_mut(&(kind, id.to_owned())) {
            Some(e) => e.traces.drain(..).rev().collect(),
            None => Vec::new(),
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    // --- documents

    /// Parses and checks a document against the home and the engine's
    /// other documents. Does not store it.
    pub fn check(&self, doc: &Value, home: &dyn Home) -> Result<Document, Vec<Problem>> {
        let lookup = |k: DocKind, id: &str| self.docs.get(&(k, id.to_owned())).and_then(|e| e.doc.clone());
        // A document is checked as the person who saved it reads calendars.
        let kind = doc.get("type").and_then(Value::as_str).and_then(DocKind::parse);
        let id = doc.get("id").and_then(Value::as_str).unwrap_or_default();
        let reader = kind.map(|k| self.reader_of(k, id)).unwrap_or_default();
        check::check_as(doc, home, &lookup, &reader)
    }

    /// Checks, then adds or replaces (same type and id). Replacing a
    /// document with runs in progress stops them.
    pub fn put(&mut self, doc: Value, home: &dyn Home, now: i64) -> Result<Document, Vec<Problem>> {
        let parsed = self.check(&doc, home)?;
        let key = (parsed.kind(), parsed.id().to_owned());
        if !self.docs.contains_key(&key) && self.docs.len() >= self.limits.documents {
            return Err(vec![Problem::new(
                "",
                ProblemCode::Limit,
                format!(
                    "the home has {} documents, the most there may be",
                    self.docs.len()
                ),
            )]);
        }
        self.store(home, now, parsed.clone(), Vec::new());
        Ok(parsed)
    }

    /// As [`Engine::put`], for a save that changes only a rule's `enabled`
    /// or `archived` (docs/contracts/rules.md, "Chat"): accepted when the
    /// document's only problems are `chat_off` and `not_member`, which it
    /// keeps and Rule health shows. Anything else is refused as `put`
    /// refuses it: a problem of another kind, a document not stored yet,
    /// or one that differs from the stored one in more than these two
    /// fields. Who last saved the document is the core's, and this does
    /// not change it.
    pub fn put_switch(&mut self, doc: Value, home: &dyn Home, now: i64) -> Result<Document, Vec<Problem>> {
        let problems = match self.check(&doc, home) {
            Ok(_) => return self.put(doc, home, now),
            Err(p) => p,
        };
        if crate::breaks(&problems) {
            return Err(problems);
        }
        let Ok(parsed) = doc::parse(&doc) else {
            return Err(problems);
        };
        let key = (parsed.kind(), parsed.id().to_owned());
        let same = self
            .docs
            .get(&key)
            .and_then(|e| e.doc.as_deref())
            .is_some_and(|old| only_switched(old, &parsed));
        if !same {
            return Err(problems);
        }
        self.store(home, now, parsed.clone(), problems);
        Ok(parsed)
    }

    /// Loads a stored document at start without refusing it. One that no
    /// longer checks is kept, marked broken, and does not run. Load every
    /// document, then call [`Engine::recheck_all`] once, so that references
    /// between them are found whatever the order.
    pub fn load(&mut self, doc: Value, home: &dyn Home, now: i64) {
        match doc::parse(&doc) {
            Ok(parsed) => {
                let lookup =
                    |k: DocKind, id: &str| self.docs.get(&(k, id.to_owned())).and_then(|e| e.doc.clone());
                let reader = self.reader_of(parsed.kind(), parsed.id());
                let problems = check::check_document_as(&parsed, home, &lookup, &reader);
                self.store(home, now, parsed, problems);
            }
            Err(problems) => {
                let kind = doc.get("type").and_then(Value::as_str).and_then(DocKind::parse);
                let id = doc.get("id").and_then(Value::as_str).map(str::to_owned);
                if let (Some(kind), Some(id)) = (kind, id) {
                    let entry = self.docs.entry((kind, id)).or_default();
                    entry.doc = None;
                    entry.raw = Some(doc);
                    entry.problems = problems;
                }
            }
        }
    }

    fn store(&mut self, home: &dyn Home, now: i64, doc: Document, problems: Vec<Problem>) {
        self.plan_changed();
        let kind = doc.kind();
        let id = doc.id().to_owned();
        self.stop_runs_of(home, now, kind, &id, "the document was changed");
        self.unindex(kind, &id);
        let protected = check::commands_protected(&doc, home);
        let internet = check::uses_internet(&doc, home);
        let homes = check::other_homes(&doc, home);
        let entry = self.docs.entry((kind, id.clone())).or_default();
        entry.doc = Some(Arc::new(doc));
        entry.raw = None;
        entry.problems = problems;
        let dropped: Vec<Queued> = entry.queue.drain(..).collect();
        entry.protected = protected;
        entry.internet = internet;
        entry.homes = homes;
        // Saved again: Rule health shows chat's issues of its runs from now on.
        entry.chat_issue = None;
        self.queued_dropped(dropped);
        self.index_doc(home, now, kind, &id);
        self.recheck_users(home, now, kind, &id);
        self.pump(home, now);
    }

    /// Removes a document; refused while others use it. Says whether a
    /// removed rule's skips went with it, so that the core writes them.
    pub fn remove(&mut self, kind: DocKind, id: &str) -> Result<bool, Vec<String>> {
        let users = self.used_by(kind, id);
        if !users.is_empty() {
            return Err(users);
        }
        self.plan_changed();
        let keys: Vec<u64> = self.runs_of(kind, id, true);
        for k in keys {
            self.end_run_quiet(k, "stopped", "the document was removed");
        }
        self.unindex(kind, id);
        if let Some(e) = self.docs.remove(&(kind, id.to_owned())) {
            self.queued_dropped(e.queue);
        }
        Ok(kind == DocKind::Rule && self.skips.forget(id))
    }

    /// Whether a rule made from a recipe would come out otherwise if it were
    /// made again from the recipe as it is now, with the answers it was given.
    fn recipe_update(&self, doc: Option<&Document>) -> Option<String> {
        let Some(Document::Rule(r)) = doc else { return None };
        let (Some(rid), Some(answers)) = (&r.recipe, &r.recipe_answers) else {
            return None;
        };
        let recipe = self.docs.get(&(DocKind::Recipe, rid.clone()))?.doc.clone()?;
        match crate::recipe::instantiate(&recipe, &Value::Object(answers.clone()), &r.id, &r.name) {
            Ok(fresh) => {
                let now = serde_json::to_value(r).ok()?;
                let differs = ["mode", "cooldown", "variables", "when", "if", "then"]
                    .iter()
                    .any(|k| now.get(*k) != fresh.get(*k));
                differs.then(|| "available".to_owned())
            }
            Err(p) if p.iter().any(|x| x.code == ProblemCode::MissingArgument) => {
                Some("needs_answers".to_owned())
            }
            Err(_) => None,
        }
    }

    pub fn get(&self, kind: DocKind, id: &str) -> Option<&Document> {
        self.docs.get(&(kind, id.to_owned()))?.doc.as_deref()
    }

    /// The stored JSON of a document that cannot be read.
    pub fn unreadable(&self, kind: DocKind, id: &str) -> Option<&Value> {
        self.docs.get(&(kind, id.to_owned()))?.raw.as_ref()
    }

    pub fn list(&self, kind: DocKind) -> Vec<&Document> {
        self.docs
            .iter()
            .filter(|((k, _), _)| *k == kind)
            .filter_map(|(_, e)| e.doc.as_deref())
            .collect()
    }

    pub fn state(&self, kind: DocKind, id: &str) -> Option<EntryState> {
        let e = self.docs.get(&(kind, id.to_owned()))?;
        Some(EntryState {
            recipe_update: self.recipe_update(e.doc.as_deref()),
            running: self.runs_of(kind, id, false).len() as u32,
            last_run: e.last_run.map(format_rfc3339),
            last_result: e.last_result.clone(),
            needs_internet: self.needs_internet(kind, id),
            depends_on: self.depends_on(kind, id),
            runs_on: "this machine".into(),
            used_by: self.used_by(kind, id),
            broken: crate::breaks(&e.problems),
            problems: e.problems.clone(),
            protected: self.is_protected(kind, id),
        })
    }

    /// The linked homes a document depends on: whose devices it names,
    /// itself or through the routines and scenes it runs.
    fn depends_on(&self, kind: DocKind, id: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo = vec![(kind, id.to_owned())];
        let mut seen: Vec<(DocKind, String)> = Vec::new();
        while let Some(k) = todo.pop() {
            if seen.contains(&k) || seen.len() > self.limits.documents {
                continue;
            }
            let Some(e) = self.docs.get(&k) else { continue };
            for h in &e.homes {
                if !out.contains(h) {
                    out.push(h.clone());
                }
            }
            if let Some(d) = &e.doc {
                todo.extend(check::runs_of(d));
            }
            seen.push(k);
        }
        out
    }

    /// Whether a document needs the internet: it names a device whose values
    /// come from there, itself or through the routines and scenes it runs.
    fn needs_internet(&self, kind: DocKind, id: &str) -> bool {
        let mut todo = vec![(kind, id.to_owned())];
        let mut seen: Vec<(DocKind, String)> = Vec::new();
        while let Some(k) = todo.pop() {
            if seen.contains(&k) || seen.len() > self.limits.documents {
                continue;
            }
            let Some(e) = self.docs.get(&k) else { continue };
            if e.internet {
                return true;
            }
            if let Some(d) = &e.doc {
                todo.extend(check::runs_of(d));
            }
            seen.push(k);
        }
        false
    }

    /// Whether a document commands a protected kind, itself or through the
    /// routines and scenes it runs.
    fn is_protected(&self, kind: DocKind, id: &str) -> bool {
        let mut todo = vec![(kind, id.to_owned())];
        let mut seen: Vec<(DocKind, String)> = Vec::new();
        while let Some(k) = todo.pop() {
            if seen.contains(&k) || seen.len() > self.limits.documents {
                continue;
            }
            let Some(e) = self.docs.get(&k) else { continue };
            if e.protected {
                return true;
            }
            if let Some(d) = &e.doc {
                todo.extend(check::runs_of(d));
            }
            seen.push(k);
        }
        false
    }

    /// Traces, newest first, running ones included; at most `limits.traces`.
    pub fn traces(&self, kind: DocKind, id: &str) -> Vec<Trace> {
        let mut out: Vec<Trace> = self
            .runs
            .values()
            .rev()
            .filter(|r| r.kind == kind && r.doc_id == id)
            .map(|r| r.trace.clone())
            .collect();
        if let Some(e) = self.docs.get(&(kind, id.to_owned())) {
            out.extend(e.traces.iter().cloned());
        }
        out.truncate(self.limits.traces);
        out
    }

    /// Gives back traces the core kept from before a restart, newest first.
    pub fn restore_traces(&mut self, kind: DocKind, id: &str, traces: Vec<Trace>) {
        let max = self.limits.traces;
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            e.traces = traces.into_iter().take(max).collect();
        }
    }

    /// After devices, places, people, the location or the time zone change:
    /// broken documents may work again, working ones may break.
    pub fn recheck_all(&mut self, home: &dyn Home, now: i64) {
        let keys: Vec<(DocKind, String)> = self.docs.keys().cloned().collect();
        self.recheck(home, now, &keys);
    }

    /// After the home's time zone or location changed (rules.md, "Times are
    /// the home's"): every document is checked again (a `sun` trigger needs
    /// a location), every time and sun trigger is worked out for its next
    /// moment and its timer set to it, and every expression that compares
    /// with a time (`becomes_true`, a run's `wait_until` and `wait_for`) is
    /// evaluated again now, as when such a moment comes. A delay keeps its
    /// length.
    pub fn time_changed(&mut self, home: &dyn Home, now: i64) {
        self.plan_changed();
        self.recheck_all(home, now);
        let mut trigs: Vec<(String, u8)> = self
            .trig_keys
            .keys()
            .filter(|(rule, i)| {
                self.rule_trigger(rule, *i).is_some_and(|(doc, ti)| {
                    matches!(doc.as_ref(), Document::Rule(r) if matches!(r.when[ti].what, When::BecomesTrue { .. }))
                })
            })
            .cloned()
            .collect();
        trigs.sort();
        for (rule, i) in trigs {
            self.reeval_trigger(home, now, &rule, i, None);
        }
        let waits: Vec<(u64, u16)> = self
            .runs
            .iter()
            .flat_map(|(key, run)| {
                run.fibers
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| !f.done && matches!(f.wait, Wait::Until { .. } | Wait::For { .. }))
                    .map(move |(fi, _)| (*key, fi as u16))
            })
            .collect();
        for (key, fi) in waits {
            let Some(trigger) = self.waiting_trigger(key, fi) else {
                // A `wait_until`.
                self.reeval_run(home, now, key, fi);
                continue;
            };
            if matches!(trigger.what, When::BecomesTrue { .. }) {
                self.reeval_run(home, now, key, fi);
            } else if matches!(trigger.what, When::Time { .. } | When::Sun { .. }) {
                let next = self.next_trigger_time(home, now, &trigger.what);
                if let Some(Wait::For { next_at, .. }) = self.wait_mut(key, fi) {
                    *next_at = next;
                }
                self.rearm_run(key, fi);
            }
        }
        self.pump(home, now);
    }

    fn recheck_users(&mut self, home: &dyn Home, now: i64, kind: DocKind, id: &str) {
        let users: Vec<(DocKind, String)> = self
            .docs
            .iter()
            .filter(|(_, e)| {
                e.doc
                    .as_ref()
                    .is_some_and(|d| check::references(d).iter().any(|(k, i)| *k == kind && i == id))
            })
            .map(|(k, _)| k.clone())
            .collect();
        self.recheck(home, now, &users);
    }

    fn recheck(&mut self, home: &dyn Home, now: i64, keys: &[(DocKind, String)]) {
        let results: Vec<Rechecked> = {
            let lookup =
                |k: DocKind, id: &str| self.docs.get(&(k, id.to_owned())).and_then(|e| e.doc.clone());
            keys.iter()
                .filter_map(|k| {
                    let doc = self.docs.get(k)?.doc.clone()?;
                    let reader = self.reader_of(k.0, &k.1);
                    Some((
                        k.clone(),
                        check::check_document_as(&doc, home, &lookup, &reader),
                        check::commands_protected(&doc, home),
                        check::uses_internet(&doc, home),
                        check::other_homes(&doc, home),
                    ))
                })
                .collect()
        };
        for ((kind, id), problems, protected, internet, homes) in results {
            let Some(e) = self.docs.get_mut(&(kind, id.clone())) else {
                continue;
            };
            let was_ok = !crate::breaks(&e.problems);
            let ok = !crate::breaks(&problems);
            let first = problems
                .iter()
                .find(|p| p.code.breaks())
                .map(|p| p.message.clone())
                .unwrap_or_default();
            e.problems = problems;
            e.protected = protected;
            e.internet = internet;
            e.homes = homes;
            match (was_ok, ok) {
                (true, false) => {
                    let runs = self.runs_of(kind, &id, true);
                    for k in runs {
                        self.end_run(
                            home,
                            now,
                            k,
                            "error",
                            Some(format!("it no longer checks: {first}")),
                        );
                    }
                    self.unindex(kind, &id);
                }
                (false, true) => self.index_doc(home, now, kind, &id),
                (true, true) => self.refresh_times(home, now, kind, &id),
                (false, false) => {}
            }
        }
        self.pump(home, now);
    }

    /// `rules/<id>` and `routines/<id>` that use a routine or a scene.
    fn used_by(&self, kind: DocKind, id: &str) -> Vec<String> {
        if !matches!(kind, DocKind::Routine | DocKind::Scene | DocKind::Rule) {
            return Vec::new();
        }
        self.docs
            .iter()
            .filter(|((k, i), _)| !(*k == kind && i == id) && *k != DocKind::Recipe)
            .filter(|(_, e)| {
                e.doc
                    .as_ref()
                    .is_some_and(|d| check::references(d).iter().any(|(k, i)| *k == kind && i == id))
            })
            .map(|((k, i), _)| format!("{}/{i}", k.plural()))
            .collect()
    }

    /// Runs in progress, and runs waiting in a queue, as data: the core
    /// keeps it in `state.db` when it stops and gives it back with
    /// [`Engine::restore_runs`] when it starts. Dry runs are not kept.
    pub fn save_runs(&self) -> Value {
        self.saved(false)
    }

    /// The copy the core keeps at once when the engine asks
    /// (`Output::SaveRuns`), without an orderly stop: the runs that wait,
    /// or waited, for an answer, a notification's or a message's, with the
    /// routines they run, as they are now, and the ring of ended runs. It
    /// is asked for when such a wait starts, when such a run leaves a wait
    /// for an answer, a delay or a `wait_for`, when it ends, and after a
    /// start that gave runs back, so that a power cut brings back each of
    /// them never from one of those waits it already left, and no run that
    /// ended; not after each command's outcome. Other runs and the queues
    /// are kept at an orderly stop only ([`Engine::save_runs`]).
    pub fn save_kept_runs(&self) -> Value {
        self.saved(true)
    }

    fn saved(&self, kept_only: bool) -> Value {
        let runs: Vec<SavedRun> = self
            .runs
            .values()
            .filter(|r| !r.dry && (r.kept || !kept_only))
            .map(|r| SavedRun {
                id: r.id.clone(),
                kind: r.kind,
                doc_id: r.doc_id.clone(),
                doc_hash: doc_hash(&r.doc),
                lineage: r.lineage.clone(),
                vars: r.vars.clone(),
                facts: calendar::saved_facts(&r.facts),
                fibers: r.fibers.clone(),
                steps_run: r.steps_run,
                trace: r.trace.clone(),
                problems: r.problems,
                parent: r.parent.clone(),
                children: r.children.clone(),
                untraced: r.untraced,
                behind: r.behind.clone(),
                mark: r.mark.clone(),
                message: r.message.clone(),
                sent: r.sent.clone(),
                passes: r.passes.clone(),
                kept: r.kept,
                took: r.took.clone(),
            })
            .collect();
        let queued: Vec<SavedQueue> = self
            .docs
            .iter()
            .filter(|(_, e)| !e.queue.is_empty() && !kept_only)
            .filter_map(|((kind, id), e)| {
                Some(SavedQueue {
                    kind: *kind,
                    id: id.clone(),
                    doc_hash: doc_hash(e.doc.as_ref()?),
                    runs: e
                        .queue
                        .iter()
                        .map(|q| Queued {
                            facts: calendar::saved_facts(&q.facts),
                            ..q.clone()
                        })
                        .collect(),
                })
            })
            .collect();
        serde_json::to_value(Saved {
            format: 1,
            runs,
            queued,
            ended: self.ended.iter().cloned().collect(),
        })
        .unwrap_or(Value::Null)
    }

    /// Gives back what [`Engine::save_runs`] kept, after every document is
    /// loaded and checked. A run whose document changed, or no longer
    /// checks, does not go on; its trace says so. A wait that ended while
    /// the core was stopped ends now (a delay, a timeout); a command whose
    /// outcome had not come is `unknown`. Gives how many runs go on.
    pub fn restore_runs(&mut self, saved: &Value, home: &dyn Home, now: i64) -> usize {
        let Ok(saved) = serde_json::from_value::<Saved>(saved.clone()) else {
            return 0;
        };
        if saved.format != 1 {
            return 0;
        }
        // What was kept is given back now: the copy is taken again, of the
        // kept runs as they go on, so that a power cut later brings back
        // none of those that no longer wait.
        let had = !saved.runs.is_empty() || !saved.queued.is_empty();
        let mut restored = Vec::new();
        for e in saved.ended {
            if !self.ended.iter().any(|x| x.id == e.id) {
                self.ended.push_back(e);
            }
        }
        while self.ended.len() > self.limits.ended_runs {
            self.ended.pop_front();
        }
        for mut s in saved.runs {
            let doc = self
                .docs
                .get(&(s.kind, s.doc_id.clone()))
                .filter(|e| !crate::breaks(&e.problems))
                .and_then(|e| e.doc.clone())
                .filter(|d| doc_hash(d) == s.doc_hash);
            let Some(doc) = doc else {
                let mut t = s.trace;
                t.result = "stopped".into();
                t.ended = Some(now);
                t.trigger.facts.insert(
                    "note".into(),
                    json!("the document changed, or no longer checks, while the core was stopped"),
                );
                self.keep_trace(s.kind, &s.doc_id, t);
                continue;
            };
            if self.runs.len() >= self.limits.runs || self.run_ids.contains_key(&s.id) {
                continue;
            }
            // A person's words were not kept: the run has no value for them.
            if let Some(note) = chat::lost_words_note(s.facts.said.is_some(), &mut s.vars) {
                chat::add_note(&mut s.trace.trigger.facts, note);
            }
            let key = self.next_key;
            self.next_key += 1;
            self.run_ids.insert(s.id.clone(), key);
            let reader = self.reader_of(s.kind, &s.doc_id);
            let mut facts = s.facts;
            calendar::refill_facts(home, &reader, &mut facts);
            self.runs.insert(
                key,
                Run {
                    id: s.id,
                    kind: s.kind,
                    doc_id: s.doc_id,
                    doc,
                    dry: false,
                    lineage: s.lineage,
                    vars: s.vars,
                    facts,
                    fibers: s.fibers,
                    steps_run: s.steps_run,
                    trace: s.trace,
                    problems: s.problems,
                    parent: s.parent,
                    children: s.children,
                    untraced: s.untraced,
                    stop_after: None,
                    pretend: BTreeMap::new(),
                    pretend_steps: BTreeMap::new(),
                    behind: s.behind,
                    mark: s.mark,
                    message: s.message,
                    sent: s.sent,
                    passes: s.passes,
                    redo: BTreeMap::new(),
                    kept: s.kept,
                    reader,
                    cal_texts: Vec::new(),
                    cal_reads: Vec::new(),
                    step_reads: Vec::new(),
                    list_reads: Vec::new(),
                    step_lists: Vec::new(),
                    took: s.took,
                },
            );
            restored.push(key);
        }
        for q in saved.queued {
            let goes_on = self.docs.get(&(q.kind, q.id.clone())).is_some_and(|e| {
                !crate::breaks(&e.problems) && e.doc.as_ref().is_some_and(|d| doc_hash(d) == q.doc_hash)
            });
            if !goes_on {
                // Dropped before they start: a mark they held says so.
                self.queued_dropped(q.runs);
                continue;
            }
            let reader = calendar::reader_for(&self.cal, q.kind, &q.id, self.is_protected(q.kind, &q.id));
            if let Some(e) = self.docs.get_mut(&(q.kind, q.id)) {
                // A run that waited its turn held words that were not kept:
                // its trace, once it starts, says it has no value for them.
                e.queue = q
                    .runs
                    .into_iter()
                    .take(10)
                    .map(|mut r| {
                        if let Some(note) = chat::lost_words_note(r.facts.said.is_some(), &mut r.args) {
                            chat::add_note(&mut r.facts.extra, note);
                        }
                        calendar::refill_facts(home, &reader, &mut r.facts);
                        r
                    })
                    .collect();
            }
        }
        for key in &restored {
            self.rearm_restored(now, *key);
        }
        self.resolve_pending_again();
        // A routine a run waited for that did not come back.
        let mut orphans = Vec::new();
        for key in &restored {
            let Some(run) = self.runs.get(key) else { continue };
            for (fi, f) in run.fibers.iter().enumerate() {
                if let Wait::Routine { child, trace, .. } = &f.wait {
                    let gone = match child {
                        Some(c) => !self.run_ids.contains_key(c),
                        None => !self.docs.values().any(|e| {
                            e.queue
                                .iter()
                                .any(|q| q.parent.as_ref() == Some(&(run.id.clone(), fi as u16)))
                        }),
                    };
                    if gone {
                        orphans.push((*key, fi as u16, *trace));
                    }
                }
            }
        }
        for (key, fi, trace) in orphans {
            let note = "the routine it waited for did not go on after the restart".to_owned();
            self.trace_end(key, trace, now, "stopped", Some(note));
            self.mark_problem(key);
            self.resume(key, fi);
        }
        self.tick(home, now);
        self.pump(home, now);
        if had {
            self.save_now();
        }
        restored.iter().filter(|k| self.runs.contains_key(k)).count()
    }

    fn rearm_restored(&mut self, now: i64, key: u64) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let doc = run.doc.clone();
        let mut ready = Vec::new();
        let mut answers = Vec::new();
        let mut subs = Vec::new();
        let mut redo = Vec::new();
        for (fi, f) in run.fibers.iter_mut().enumerate() {
            let fi = fi as u16;
            if f.done {
                continue;
            }
            let step = f
                .stack
                .last()
                .and_then(|fr| resolve(&doc, &fr.path).and_then(|l| l.get(fr.idx)));
            match &mut f.wait {
                Wait::Ready => ready.push(fi),
                Wait::Outcome { ops, deadline, .. } => {
                    for o in ops.iter_mut().filter(|o| o.outcome.is_none()) {
                        o.outcome = Some(Outcome::Unknown);
                        o.evidence = Some("the core restarted before the outcome came".into());
                    }
                    *deadline = now;
                }
                Wait::Answer { notification, .. } => answers.push((notification.clone(), fi)),
                // Chat had not said it stored the message: the step runs
                // again with the same key, which chat answers with the
                // message it stored, if it did.
                Wait::Message {
                    key: mk,
                    stored: false,
                    trace,
                    ..
                } => {
                    redo.push((mk.step.clone(), mk.pass, *trace));
                    f.wait = Wait::Ready;
                    ready.push(fi);
                }
                Wait::Until { .. } => {
                    if let Some(Step {
                        what: Do::WaitUntil { expr, .. },
                        ..
                    }) = step
                    {
                        subs.push((fi, expr_keys(expr)));
                    }
                }
                Wait::For { .. } => {
                    if let Some(Step {
                        what: Do::WaitFor { trigger, .. },
                        ..
                    }) = step
                    {
                        subs.push((fi, trigger_keys(&trigger.what)));
                    }
                }
                _ => {}
            }
        }
        for (step, pass, trace) in redo {
            run.redo.insert(step, pass);
            if let Some(s) = trace.and_then(|t| run.trace.steps.get_mut(t)) {
                s.ended = Some(now);
                s.result = Some("stopped".into());
                s.note = Some("the core restarted before chat said it stored the message; it is written again with the same key".into());
            }
        }
        let n = run.fibers.len();
        for fi in ready {
            self.ready.push_back((key, fi));
        }
        for (id, fi) in answers {
            self.answers.insert(id, (key, fi));
        }
        for (fi, keys) in subs {
            self.subscribe(key, fi, keys);
        }
        for fi in 0..n {
            self.rearm_run(key, fi as u16);
        }
    }

    /// Webhook ids that rules and waiting runs listen for.
    pub fn webhooks(&self) -> Vec<String> {
        let mut out: Vec<String> = self.index.webhooks.keys().cloned().collect();
        out.sort();
        out
    }

    /// Pauses the home's rules (`Some(why)`) or resumes them (`None`). On a
    /// pause the rules' runs end `stopped` with `why`; routines and scenes
    /// go on.
    pub fn set_paused(&mut self, why: Option<String>, now: i64) {
        if why != self.paused {
            self.plan_changed();
        }
        if let Some(w) = &why {
            let keys: Vec<u64> = self
                .runs
                .iter()
                .filter(|(_, r)| r.kind == DocKind::Rule && r.parent.is_none())
                .map(|(k, _)| *k)
                .collect();
            for k in keys {
                self.finish_run(k, now, "stopped", Some(w.clone()));
            }
        }
        self.paused = why;
    }

    /// Whether the home's rules are paused.
    pub fn paused(&self) -> bool {
        self.paused.is_some()
    }

    /// Holds the rules back while the past of a demo's home is made
    /// (homesm-core's demo/maker.rs), where the clock goes from one moment
    /// to the next: no change, time or event starts a rule, and none leaves a
    /// trace. What is asked for runs: a document run by hand, and a rule that
    /// a message of chat starts.
    pub fn set_held(&mut self, held: bool) {
        self.held = held;
    }

    /// The runs under way that end or go on without waiting for a time or a
    /// person: each waits for a command's outcome, or for chat to store its
    /// message. As `rules/washer_leak, step stop`.
    pub fn busy(&self) -> Vec<String> {
        let waits = |f: &Fiber| {
            !f.done
                && matches!(
                    f.wait,
                    Wait::Ready | Wait::Outcome { .. } | Wait::Message { stored: false, .. }
                )
        };
        let mut out = Vec::new();
        for r in self.runs.values() {
            for f in r.fibers.iter().filter(|f| waits(f)) {
                let step = f.wait.trace().and_then(|t| r.trace.steps.get(t));
                out.push(format!(
                    "{}/{}, step {}",
                    r.kind.plural(),
                    r.doc_id,
                    step.map_or("?", |s| s.id.as_str())
                ));
            }
        }
        out
    }

    /// The first moment a run under way waits for.
    pub fn runs_wake(&self) -> Option<i64> {
        self.run_timers.values().flatten().map(|(t, _)| *t).min()
    }

    pub fn take_outputs(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.outputs)
    }

    /// When the engine must be called with `tick` next, if no other input
    /// comes first.
    pub fn next_wake(&self) -> Option<i64> {
        self.timers.keys().next().map(|(t, _)| *t)
    }

    // --- indexing

    fn index_doc(&mut self, home: &dyn Home, now: i64, kind: DocKind, id: &str) {
        self.plan_changed();
        if kind != DocKind::Rule {
            return;
        }
        let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) else {
            return;
        };
        if crate::breaks(&e.problems) {
            return;
        }
        let Some(doc) = e.doc.clone() else { return };
        let Document::Rule(rule) = doc.as_ref() else {
            return;
        };
        if !rule.enabled {
            return;
        }
        e.trig = vec![TrigState::default(); rule.when.len()];
        for (i, t) in rule.when.iter().enumerate() {
            let i = i as u8;
            let keys = trigger_keys(&t.what);
            for k in &keys {
                self.index.add(k, Sub::Trig(id.to_owned(), i));
            }
            self.trig_keys.insert((id.to_owned(), i), keys);
            self.init_trigger(home, now, id, i, t);
            if let When::Calendar(c) = &t.what {
                self.cal_plan(home, now, id, i, &t.id, c);
            }
            self.rearm_trig(id, i);
        }
    }

    fn unindex(&mut self, kind: DocKind, id: &str) {
        self.plan_changed();
        if kind != DocKind::Rule {
            return;
        }
        let n = self.docs.get(&(kind, id.to_owned())).map_or(0, |e| e.trig.len());
        for i in 0..n {
            let i = i as u8;
            if let Some(keys) = self.trig_keys.remove(&(id.to_owned(), i)) {
                for k in keys {
                    self.index.remove(&k, &Sub::Trig(id.to_owned(), i));
                }
            }
            if let Some(ts) = self.trig_timers.remove(&(id.to_owned(), i)) {
                for t in ts {
                    self.timers.remove(&t);
                }
            }
        }
        // Its calendar moments go with it: a rule saved again plans its own.
        self.cal_forget(id);
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            e.trig.clear();
        }
    }

    fn rule_trigger(&self, id: &str, i: u8) -> Option<(Arc<Document>, usize)> {
        let e = self.docs.get(&(DocKind::Rule, id.to_owned()))?;
        let doc = e.doc.clone()?;
        let Document::Rule(r) = doc.as_ref() else {
            return None;
        };
        if (i as usize) >= r.when.len() || e.trig.len() <= i as usize {
            return None;
        }
        Some((doc, i as usize))
    }

    fn trig_state(&mut self, id: &str, i: u8) -> Option<&mut TrigState> {
        self.docs
            .get_mut(&(DocKind::Rule, id.to_owned()))?
            .trig
            .get_mut(i as usize)
    }

    fn next_trigger_time(&self, home: &dyn Home, now: i64, w: &When) -> Option<i64> {
        match w {
            When::Time {
                at: doc::TimeAt::Fixed(at),
                days,
            } => {
                let secs = parse_time_of_day(at)?;
                calendar::next_time_on_days(home, now, secs, days.as_deref())
            }
            When::Time {
                at:
                    doc::TimeAt::Value(ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    }),
                days,
            } => {
                let cur = home.value(device, part, capability, value)?;
                if matches!(cur.quality, Quality::Unknown | Quality::Unavailable) {
                    return None;
                }
                let (kind, unit) = value_def(capability, value);
                match from_data(&cur.data, kind, unit)? {
                    Val::TimeOfDay(secs) => calendar::next_time_on_days(home, now, secs, days.as_deref()),
                    Val::Instant(t) if t > now => Some(t),
                    _ => None,
                }
            }
            When::Sun { event, offset } => {
                let (lat, lon) = home.location()?;
                let off = offset.as_deref().and_then(doc::offset_ms).unwrap_or(0);
                timing::next_sun_event(now, lat, lon, *event, off)
            }
            _ => None,
        }
    }

    fn init_trigger(&mut self, home: &dyn Home, now: i64, id: &str, i: u8, t: &Trigger) {
        let next = self.next_trigger_time(home, now, &t.what);
        let mut state = TrigState {
            next_at: next,
            ..TrigState::default()
        };
        match &t.what {
            When::BecomesTrue { expr, hold } => {
                let reader = self.reader_of(DocKind::Rule, id);
                let (r, boundary, _) = self.eval_free_as(home, now, expr, None, true, Some(&reader));
                state.last = r.and_then(|v| if let Val::Bool(b) = v { Some(b) } else { None });
                state.boundary = boundary;
                if state.last == Some(true)
                    && let Some(h) = hold.as_ref().and_then(doc::Dur::ms)
                {
                    // Counting resumes from when the values it reads last changed.
                    let since = expr_keys(expr)
                        .iter()
                        .filter_map(|k| match k {
                            Key::Value(v) => {
                                let mut it = v.split('\u{1f}');
                                let (d, p, c, val) = (it.next()?, it.next()?, it.next()?, it.next()?);
                                home.value(d, p, c, val).map(|c| c.since)
                            }
                            _ => None,
                        })
                        .max()
                        .unwrap_or(now);
                    if since + h > now {
                        state.pending = Some(Pending {
                            at: since + h,
                            facts: Facts {
                                id: Some(t.id.clone()),
                                at: now,
                                ..Facts::default()
                            },
                            cause: None,
                            behind: None,
                        });
                    }
                }
            }
            When::ValueChanges {
                value:
                    ValueRef::Ref {
                        device,
                        part,
                        capability,
                        value,
                    },
                from: None,
                to,
                hold: Some(h),
            } => {
                // A `for` that was counting before a restart goes on, from
                // when the value changed.
                if let (Some(h), Some(cur)) = (h.ms(), home.value(device, part, capability, value))
                    && !matches!(cur.quality, Quality::Unknown | Quality::Unavailable)
                {
                    let (kind, unit) = value_def(capability, value);
                    let v = from_data(&cur.data, kind, unit);
                    let matches = match (to, &v) {
                        (None, Some(_)) => true,
                        (Some(to), Some(v)) => {
                            let (want, _, _) = self.eval_free(home, now, to, None, false);
                            want.is_some_and(|w| equal(v, &w) == Some(true))
                        }
                        _ => false,
                    };
                    if matches && cur.since + h > now {
                        // After a restart the core says what caused the
                        // value, read as a change that arrives now.
                        let cause = home.value_cause(device, part, capability, value);
                        state.pending = Some(Pending {
                            at: cur.since + h,
                            facts: self
                                .value_facts(home, now, &t.id, device, part, capability, value, v, None),
                            behind: self.person_of_cause(cause.as_ref()),
                            cause,
                        });
                    }
                }
            }
            When::BestHours { in_a_row, .. } => {
                let counted = self.best_counted(id, i as usize, in_a_row.unwrap_or(false));
                if let Some(p) = self.best_plan(home, now, &t.what, &counted)
                    && p.start <= now
                {
                    // It began before this start (or before the rule was saved).
                    state.best_fired.push(p.start);
                }
            }
            When::ValueChanges {
                value:
                    ValueRef::Group {
                        place,
                        kind,
                        include_inner_places,
                        capability,
                        value,
                    },
                from: None,
                to,
                hold: Some(h),
            } => {
                let group = Target::Group {
                    place: place.clone(),
                    kind: kind.clone(),
                    include_inner_places: *include_inner_places,
                };
                let want = to
                    .as_ref()
                    .and_then(|to| self.eval_free(home, now, to, None, false).0);
                for (device, part) in resolve_parts(home, &group, None, capability).unwrap_or_default() {
                    let (Some(h), Some(cur)) = (h.ms(), home.value(&device, &part, capability, value)) else {
                        continue;
                    };
                    if matches!(cur.quality, Quality::Unknown | Quality::Unavailable) {
                        continue;
                    }
                    let (vk, unit) = value_def(capability, value);
                    let v = from_data(&cur.data, vk, unit);
                    let matches = match (to, &v, &want) {
                        (None, Some(_), _) => true,
                        (Some(_), Some(v), Some(w)) => equal(v, w) == Some(true),
                        _ => false,
                    };
                    if matches && cur.since + h > now {
                        let facts =
                            self.value_facts(home, now, &t.id, &device, &part, capability, value, v, None);
                        let cause = home.value_cause(&device, &part, capability, value);
                        state.parts.insert(
                            format!("{device}\u{1f}{part}"),
                            Pending {
                                at: cur.since + h,
                                facts,
                                behind: self.person_of_cause(cause.as_ref()),
                                cause,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
        let best = matches!(t.what, When::BestHours { .. });
        if let Some(s) = self.trig_state(id, i) {
            *s = state;
        }
        if best {
            self.best_rearm(home, now, id, i);
        }
    }

    /// `best_hours`: the next chosen hour (or window) that has not fired, among
    /// the hours of the stretch of the day it covers that are known and not
    /// over. `fired` are the starts it fired for.
    fn best_plan(&self, home: &dyn Home, now: i64, w: &When, fired: &[i64]) -> Option<BestPick> {
        let c = self.best_choice(home, now, w, fired)?;
        let (start, mean) = *c.picks.first()?;
        Some(BestPick {
            start,
            end: start + c.hours * HOUR,
            mean,
            unit: c.unit,
            period_end: c.period_end,
        })
    }

    /// `best_hours`: every hour (or the window) still to fire in the stretch
    /// of the day that ends next after `now`, the earliest first; none when
    /// the trigger cannot be read (no such device, no time of day).
    fn best_choice(&self, home: &dyn Home, now: i64, w: &When, fired: &[i64]) -> Option<BestChoice> {
        let When::BestHours {
            device,
            capability,
            value,
            pick,
            hours,
            in_a_row,
            from,
            until,
        } = w
        else {
            return None;
        };
        let tz = home.time_zone();
        let end = timing::next_time_of_day(&tz, now, parse_time_of_day(until)?, None)?;
        let start = match from.as_deref().and_then(parse_time_of_day) {
            Some(f) => timing::next_time_of_day(&tz, end - DAY - 1, f, None).filter(|s| *s < end)?,
            None => end - DAY,
        };
        let fired_here: Vec<i64> = fired
            .iter()
            .copied()
            .filter(|f| *f >= start && *f < end)
            .collect();
        let d = home.device(device)?;
        let (vk, unit) = value_def(capability, value);
        let (sk, su) = value_def(capability, "starts");
        let mut known: Vec<(i64, f64)> = Vec::new();
        let mut seen_unit = crate::value::Unit::NONE;
        for p in &d.parts {
            if p.id != "now" && !p.id.starts_with("hour_") {
                continue;
            }
            let read = |v: &str, k, u| {
                home.value(device, &p.id, capability, v)
                    .filter(|c| !matches!(c.quality, Quality::Unknown | Quality::Unavailable))
                    .and_then(|c| from_data(&c.data, k, u))
            };
            let (Some(Val::Instant(s)), Some(Val::Num(n, u))) =
                (read("starts", sk, su), read(value, vk, unit))
            else {
                continue;
            };
            seen_unit = u;
            if s >= start && s + HOUR <= end && s + HOUR > now && !known.iter().any(|(k, _)| *k == s) {
                known.push((s, n));
            }
        }
        known.sort_by_key(|(s, _)| *s);
        let better = |a: f64, b: f64| match pick {
            doc::Pick::Lowest => a < b,
            doc::Pick::Highest => a > b,
        };
        let n = *hours as usize;
        let (picks, len) = if in_a_row.unwrap_or(false) {
            let mut picks = Vec::new();
            if fired_here.is_empty() {
                // The run of `hours` hours one after another with the best sum.
                let mut best: Option<(i64, f64)> = None;
                for w in known.windows(n) {
                    let row = w.windows(2).all(|x| x[1].0 == x[0].0 + HOUR);
                    if !row {
                        continue;
                    }
                    let sum: f64 = w.iter().map(|(_, v)| v).sum();
                    if best.is_none_or(|(_, b)| better(sum, b)) {
                        best = Some((w[0].0, sum));
                    }
                }
                picks.extend(best.map(|(s, sum)| (s, sum / n as f64)));
            }
            (picks, n)
        } else {
            let need = n.saturating_sub(fired_here.len());
            let mut free: Vec<(i64, f64)> = known
                .into_iter()
                .filter(|(s, _)| !fired_here.contains(s))
                .collect();
            free.sort_by(|a, b| {
                let o = a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal);
                let o = if matches!(pick, doc::Pick::Highest) {
                    o.reverse()
                } else {
                    o
                };
                o.then(a.0.cmp(&b.0))
            });
            free.truncate(need);
            free.sort_by_key(|(s, _)| *s);
            (free, 1)
        };
        Some(BestChoice {
            picks,
            hours: len as i64,
            unit: seen_unit,
            period_end: end,
        })
    }

    /// Sets when a `best_hours` trigger looks again: at its next chosen hour,
    /// at the end of its stretch of the day, and at least hourly.
    fn best_rearm(&mut self, home: &dyn Home, now: i64, rule: &str, i: u8) {
        self.plan_changed();
        let Some((doc, ti)) = self.rule_trigger(rule, i) else {
            return;
        };
        let Document::Rule(r) = doc.as_ref() else { return };
        let row = matches!(
            r.when[ti].what,
            When::BestHours {
                in_a_row: Some(true),
                ..
            }
        );
        let fired = self.best_counted(rule, ti, row);
        let plan = self.best_plan(home, now, &r.when[ti].what, &fired);
        let mut next = match &plan {
            Some(p) => p.start.max(now).min(p.period_end),
            None => now + HOUR,
        };
        // An hour left out still to come wakes it, to trace it at its time.
        if !row {
            let traced = self
                .trig_state(rule, i)
                .map(|s| s.best_fired.clone())
                .unwrap_or_default();
            for (start, _) in self.skips.hours_of(rule, ti) {
                if start >= now && !traced.contains(&start) {
                    next = next.min(start);
                }
            }
        }
        if let Some(s) = self.trig_state(rule, i) {
            s.next_at = Some(next);
            s.best_fired.retain(|f| *f > now - 2 * DAY);
        }
        self.rearm_trig(rule, i);
    }

    /// Time and sun triggers again, after the location or time zone may have changed.
    fn refresh_times(&mut self, home: &dyn Home, now: i64, kind: DocKind, id: &str) {
        self.plan_changed();
        if kind != DocKind::Rule {
            return;
        }
        let Some(doc) = self.docs.get(&(kind, id.to_owned())).and_then(|e| e.doc.clone()) else {
            return;
        };
        let Document::Rule(rule) = doc.as_ref() else {
            return;
        };
        for (i, t) in rule.when.iter().enumerate() {
            if matches!(t.what, When::BestHours { .. }) {
                self.best_rearm(home, now, id, i as u8);
            } else if matches!(t.what, When::Time { .. } | When::Sun { .. }) {
                let next = self.next_trigger_time(home, now, &t.what);
                if let Some(s) = self.trig_state(id, i as u8) {
                    s.next_at = next;
                }
                self.rearm_trig(id, i as u8);
            }
        }
    }

    fn add_timer(&mut self, at: i64, t: Timer) -> TimerKey {
        self.timer_seq += 1;
        let k = (at, self.timer_seq);
        self.timers.insert(k, t);
        k
    }

    fn rearm_trig(&mut self, id: &str, i: u8) {
        if let Some(ts) = self.trig_timers.remove(&(id.to_owned(), i)) {
            for t in ts {
                self.timers.remove(&t);
            }
        }
        let Some(s) = self.trig_state(id, i) else { return };
        let times: Vec<i64> = [s.next_at, s.pending.as_ref().map(|p| p.at), s.boundary]
            .into_iter()
            .flatten()
            .chain(s.parts.values().map(|p| p.at))
            .collect();
        let keys: Vec<TimerKey> = times
            .into_iter()
            .map(|t| self.add_timer(t, Timer::Trig(id.to_owned(), i)))
            .collect();
        if !keys.is_empty() {
            self.trig_timers.insert((id.to_owned(), i), keys);
        }
    }

    fn rearm_run(&mut self, key: u64, fi: u16) {
        if let Some(ts) = self.run_timers.remove(&(key, fi)) {
            for t in ts {
                self.timers.remove(&t);
            }
        }
        let Some(times) = self
            .runs
            .get(&key)
            .and_then(|r| r.fibers.get(fi as usize))
            .map(|f| f.wait.times())
        else {
            return;
        };
        let keys: Vec<TimerKey> = times
            .into_iter()
            .map(|t| self.add_timer(t, Timer::Run(key, fi)))
            .collect();
        if !keys.is_empty() {
            self.run_timers.insert((key, fi), keys);
        }
    }

    fn subscribe(&mut self, key: u64, fi: u16, keys: Vec<Key>) {
        for k in &keys {
            self.index.add(k, Sub::Run(key, fi));
        }
        self.run_keys.entry((key, fi)).or_default().extend(keys);
    }

    /// Takes everything a fiber's wait holds on: subscriptions, timers,
    /// operations and notifications.
    fn disarm(&mut self, key: u64, fi: u16, wait: &Wait) {
        if let Some(keys) = self.run_keys.remove(&(key, fi)) {
            for k in keys {
                self.index.remove(&k, &Sub::Run(key, fi));
            }
        }
        if let Some(ts) = self.run_timers.remove(&(key, fi)) {
            for t in ts {
                self.timers.remove(&t);
            }
        }
        match wait {
            Wait::Outcome { ops, .. } => {
                for o in ops {
                    self.ops.remove(&o.op);
                }
            }
            // An answer took its entry already, and says itself that the wait
            // is over ([`Engine::on_answer_by`]).
            Wait::Answer { notification, .. } => {
                if self.answers.remove(notification).is_some() {
                    let over = Output::NotifyWaitOver {
                        id: notification.clone(),
                        answer: None,
                    };
                    self.push_output(over);
                }
            }
            // Its buttons that answer are settled: also when the wait ran
            // out before chat said it stored the message, or chat said so
            // too late for the step, which then failed.
            Wait::Message {
                key: mk,
                stored,
                wait_until,
                ..
            } if *stored || wait_until.is_some() => {
                let over = Output::MessageWaitOver { key: mk.clone() };
                self.push_output(over);
            }
            _ => {}
        }
    }

    // --- evaluation

    /// Evaluates outside a run (a trigger), or in a rule's start (`facts`).
    fn eval_free(
        &mut self,
        home: &dyn Home,
        now: i64,
        e: &Expr,
        facts: Option<&Facts>,
        boundary: bool,
    ) -> (Option<Val>, Option<i64>, Vec<String>) {
        self.eval_free_as(home, now, e, facts, boundary, None)
    }

    /// As [`Engine::eval_free`], reading calendars as `reader`.
    fn eval_free_as(
        &mut self,
        home: &dyn Home,
        now: i64,
        e: &Expr,
        facts: Option<&Facts>,
        boundary: bool,
        reader: Option<&Reader>,
    ) -> (Option<Val>, Option<i64>, Vec<String>) {
        let tz = home.time_zone();
        let mut ctx = Ctx::new(home, now, &tz, &mut self.rng, self.limits.eval_budget);
        ctx.facts = facts;
        ctx.reader = reader;
        ctx.want_boundary = boundary;
        let ev = eval(&mut ctx, e, &mut String::new());
        (ev.v, ctx.boundary, ctx.missing)
    }

    /// Evaluates in a run, with its variables and trigger facts.
    fn eval_run(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        e: &Expr,
        boundary: bool,
    ) -> (Option<Val>, Option<i64>, Vec<String>) {
        let tz = home.time_zone();
        let run = self.runs.get(&key);
        let seen;
        let home: &dyn Home = match run {
            Some(r) if !r.pretend.is_empty() => {
                seen = PretendHome {
                    home,
                    values: &r.pretend,
                    now,
                };
                &seen
            }
            _ => home,
        };
        let mut ctx = Ctx::new(home, now, &tz, &mut self.rng, self.limits.eval_budget);
        if let Some(r) = run {
            ctx.vars = Some(&r.vars);
            ctx.facts = Some(&r.facts);
            ctx.reader = Some(&r.reader);
        }
        ctx.want_boundary = boundary;
        let ev = eval(&mut ctx, e, &mut String::new());
        let mut missing = ctx.missing;
        if ctx.exhausted {
            missing.push("the expression took more than its budget of steps".into());
        }
        let texts = std::mem::take(&mut ctx.texts);
        let reads = std::mem::take(&mut ctx.reads);
        let lists = std::mem::take(&mut ctx.lists);
        let out = (ev.v, ctx.boundary, missing);
        if let Some(r) = self.runs.get_mut(&key) {
            if !texts.is_empty() {
                calendar::keep_texts(&mut r.cal_texts, texts);
            }
            for x in reads {
                if x.text.is_some() {
                    crate::calendar::keep_read(&mut r.cal_reads, x.clone());
                }
                crate::calendar::keep_read(&mut r.step_reads, x);
            }
            for x in lists {
                crate::calendar::keep_list_read(&mut r.list_reads, x.clone());
                crate::calendar::keep_list_read(&mut r.step_lists, x);
            }
        }
        out
    }

    fn eval_run_bool(&mut self, home: &dyn Home, now: i64, key: u64, e: &Expr) -> Option<bool> {
        match self.eval_run(home, now, key, e, false).0 {
            Some(Val::Bool(b)) => Some(b),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn value_facts(
        &self,
        home: &dyn Home,
        now: i64,
        trigger: &str,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        new: Option<Val>,
        old: Option<Val>,
    ) -> Facts {
        let mut extra = Map::new();
        extra.insert("capability".into(), json!(capability));
        extra.insert("value_id".into(), json!(value));
        Facts {
            id: Some(trigger.to_owned()),
            at: now,
            value: new,
            previous: old,
            device: Some(device.to_owned()),
            device_name: home.device(device).map(|d| d.name),
            part: Some(part.to_owned()),
            extra,
            ..Facts::default()
        }
    }

    /// Whether a value change fires a `value_changes` trigger.
    #[allow(clippy::too_many_arguments)]
    fn value_change(
        &mut self,
        home: &dyn Home,
        now: i64,
        t: &Trigger,
        run: Option<u64>,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        old: Option<&Data>,
        new: &Data,
    ) -> Change {
        let When::ValueChanges { from, to, .. } = &t.what else {
            return Change::Same;
        };
        if old == Some(new) {
            return Change::Same;
        }
        let quality_ok = home
            .value(device, part, capability, value)
            .is_none_or(|c| !matches!(c.quality, Quality::Unknown | Quality::Unavailable));
        let (kind, unit) = value_def(capability, value);
        let new_v = from_data(new, kind, unit);
        let old_v = old.and_then(|o| from_data(o, kind, unit));
        let (Some(new_v), Some(old_v)) = (new_v, old_v) else {
            return Change::Cancel;
        };
        if !quality_ok {
            return Change::Cancel;
        }
        for (want, v) in [(from, &old_v), (to, &new_v)] {
            if let Some(e) = want {
                let w = match run {
                    Some(k) => self.eval_run(home, now, k, e, false).0,
                    None => self.eval_free(home, now, e, None, false).0,
                };
                if w.is_none_or(|w| equal(v, &w) != Some(true)) {
                    return Change::Cancel;
                }
            }
        }
        Change::Fire(Box::new(self.value_facts(
            home,
            now,
            &t.id,
            device,
            part,
            capability,
            value,
            Some(new_v),
            Some(old_v),
        )))
    }

    // --- inputs

    /// A value changed (its data or its quality). `old` is the data before,
    /// `None` when it had none; `cause` is the cause of the change, as the
    /// command that led to it carried it.
    #[allow(clippy::too_many_arguments)]
    pub fn on_value(
        &mut self,
        home: &dyn Home,
        now: i64,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        old: Option<&Data>,
        new: &Data,
        cause: Option<&Cause>,
    ) {
        let k = vkey(device, part, capability, value);
        let subs = self.index.values.get(&k).cloned().unwrap_or_default();
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                        continue;
                    };
                    let Document::Rule(r) = doc.as_ref() else { continue };
                    let t = &r.when[ti];
                    match &t.what {
                        When::ValueChanges { hold, .. } => {
                            match self
                                .value_change(home, now, t, None, device, part, capability, value, old, new)
                            {
                                Change::Same => {}
                                Change::Cancel => {
                                    if let Some(s) = self.trig_state(&rule, i) {
                                        s.pending = None;
                                    }
                                    self.rearm_trig(&rule, i);
                                }
                                Change::Fire(facts) => match hold.as_ref().and_then(doc::Dur::ms) {
                                    Some(h) if h > 0 => {
                                        let behind = self.person_of_cause(cause);
                                        if let Some(s) = self.trig_state(&rule, i) {
                                            s.pending = Some(Pending {
                                                at: now + h,
                                                facts: *facts,
                                                cause: cause.cloned(),
                                                behind,
                                            });
                                        }
                                        self.rearm_trig(&rule, i);
                                    }
                                    _ => {
                                        if let Some(s) = self.trig_state(&rule, i) {
                                            s.pending = None;
                                        }
                                        self.rearm_trig(&rule, i);
                                        self.fire(home, now, &rule, i, *facts, cause.cloned());
                                    }
                                },
                            }
                        }
                        When::BecomesTrue { .. } => self.reeval_trigger(home, now, &rule, i, cause),
                        When::Time { .. } => {
                            // The time it waits for moved.
                            self.plan_changed();
                            let next = self.next_trigger_time(home, now, &t.what);
                            if let Some(s) = self.trig_state(&rule, i) {
                                s.next_at = next;
                            }
                            self.rearm_trig(&rule, i);
                        }
                        _ => {}
                    }
                }
                Sub::Run(key, fi) => {
                    self.run_value(home, now, key, fi, (device, part, capability, value), old, new);
                }
            }
        }
        let subs = self
            .index
            .caps
            .get(&ckey(capability, value))
            .cloned()
            .unwrap_or_default();
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let what = self
                        .rule_trigger(&rule, i)
                        .and_then(|(doc, ti)| match doc.as_ref() {
                            Document::Rule(r) => Some(r.when[ti].what.clone()),
                            _ => None,
                        });
                    let group = matches!(
                        what,
                        Some(When::ValueChanges {
                            value: ValueRef::Group { .. },
                            ..
                        })
                    );
                    if let Some(When::BestHours { device: d, .. }) = &what {
                        // The forecast moved on, or a price came: the plan again.
                        if d == device {
                            self.best_rearm(home, now, &rule, i);
                        }
                    } else if group {
                        self.group_change(
                            home,
                            now,
                            &rule,
                            i,
                            (device, part, capability, value),
                            old,
                            new,
                            cause,
                        );
                    } else {
                        self.reeval_trigger(home, now, &rule, i, cause);
                    }
                }
                Sub::Run(key, fi) => self.reeval_run(home, now, key, fi),
            }
        }
        self.pump(home, now);
    }

    /// A value changed on a part that may be one of a group trigger's: as a
    /// one-part trigger would, with a `for` of its own for each part.
    #[allow(clippy::too_many_arguments)]
    fn group_change(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        i: u8,
        (device, part, capability, value): (&str, &str, &str, &str),
        old: Option<&Data>,
        new: &Data,
        cause: Option<&Cause>,
    ) {
        let Some((doc, ti)) = self.rule_trigger(rule, i) else {
            return;
        };
        let Document::Rule(r) = doc.as_ref() else { return };
        let t = &r.when[ti];
        let When::ValueChanges {
            value:
                ValueRef::Group {
                    place,
                    kind,
                    include_inner_places,
                    ..
                },
            hold,
            ..
        } = &t.what
        else {
            return;
        };
        let group = Target::Group {
            place: place.clone(),
            kind: kind.clone(),
            include_inner_places: *include_inner_places,
        };
        let mine = resolve_parts(home, &group, None, capability)
            .is_ok_and(|ps| ps.iter().any(|(d, p)| d == device && p == part));
        if !mine {
            return;
        }
        let k = format!("{device}\u{1f}{part}");
        match self.value_change(home, now, t, None, device, part, capability, value, old, new) {
            Change::Same => {}
            Change::Cancel => {
                if let Some(s) = self.trig_state(rule, i) {
                    s.parts.remove(&k);
                }
                self.rearm_trig(rule, i);
            }
            Change::Fire(facts) => match hold.as_ref().and_then(doc::Dur::ms) {
                Some(h) if h > 0 => {
                    let behind = self.person_of_cause(cause);
                    if let Some(s) = self.trig_state(rule, i) {
                        s.parts.insert(
                            k,
                            Pending {
                                at: now + h,
                                facts: *facts,
                                cause: cause.cloned(),
                                behind,
                            },
                        );
                    }
                    self.rearm_trig(rule, i);
                }
                _ => {
                    if let Some(s) = self.trig_state(rule, i) {
                        s.parts.remove(&k);
                    }
                    self.rearm_trig(rule, i);
                    self.fire(home, now, rule, i, *facts, cause.cloned());
                }
            },
        }
    }

    /// A device part sent an event: a button press, a doorbell.
    #[allow(clippy::too_many_arguments)]
    pub fn on_event(
        &mut self,
        home: &dyn Home,
        now: i64,
        device: &str,
        part: &str,
        capability: &str,
        event: &str,
        data: &BTreeMap<String, Data>,
    ) {
        let mut subs = self
            .index
            .events
            .get(&vkey(device, part, capability, event))
            .cloned()
            .unwrap_or_default();
        subs.extend(self.index.any_events.iter().cloned());
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                        continue;
                    };
                    let Document::Rule(r) = doc.as_ref() else { continue };
                    let t = &r.when[ti];
                    if self.event_matches(home, now, &t.what, None, device, part, capability, event, data) {
                        let mut facts =
                            self.event_facts(home, now, &t.id, device, part, capability, event, data);
                        if capability == check::calendar::CALENDAR {
                            let reader = self.reader_of(DocKind::Rule, &rule);
                            self.calendar_event_facts(home, &reader, &mut facts, device, data);
                        }
                        self.fire(home, now, &rule, i, facts, None);
                    }
                }
                Sub::Run(key, fi) => {
                    let Some(t) = self.waiting_trigger(key, fi) else {
                        continue;
                    };
                    if self.event_matches(
                        home,
                        now,
                        &t.what,
                        Some(key),
                        device,
                        part,
                        capability,
                        event,
                        data,
                    ) {
                        let facts = self.event_facts(home, now, &t.id, device, part, capability, event, data);
                        self.wait_for_done(home, now, key, fi, facts);
                    }
                }
            }
        }
        self.pump(home, now);
    }

    #[allow(clippy::too_many_arguments)]
    fn event_facts(
        &self,
        home: &dyn Home,
        now: i64,
        trigger: &str,
        device: &str,
        part: &str,
        capability: &str,
        event: &str,
        data: &BTreeMap<String, Data>,
    ) -> Facts {
        let mut extra = Map::new();
        extra.insert("capability".into(), json!(capability));
        if !data.is_empty() {
            extra.insert("data".into(), json!(data));
        }
        Facts {
            id: Some(trigger.to_owned()),
            at: now,
            event: Some(event.to_owned()),
            device: Some(device.to_owned()),
            device_name: home.device(device).map(|d| d.name),
            part: Some(part.to_owned()),
            extra,
            ..Facts::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn event_matches(
        &mut self,
        home: &dyn Home,
        now: i64,
        w: &When,
        run: Option<u64>,
        device: &str,
        part: &str,
        capability: &str,
        event: &str,
        data: &BTreeMap<String, Data>,
    ) -> bool {
        let When::Event {
            target,
            capability: c,
            event: e,
            data: want,
        } = w
        else {
            return false;
        };
        if c != capability || e != event {
            return false;
        }
        let here = match target {
            Target::Part { device: d, part: p } => d == device && p == part,
            Target::Group {
                place,
                kind,
                include_inner_places,
            } => home.device(device).is_some_and(|d| {
                let in_place = d.place.as_deref().is_some_and(|dp| {
                    dp == place || (include_inner_places.unwrap_or(false) && home.place_contains(place, dp))
                });
                let k = d
                    .part(part)
                    .map(|p| p.kind.clone().unwrap_or_else(|| d.kind.clone()));
                in_place && k.as_deref() == Some(kind.as_str())
            }),
            _ => false,
        };
        if !here {
            return false;
        }
        let defs = Catalogue::get()
            .capability(capability)
            .and_then(|c| c.event(event))
            .map(|e| e.data.clone())
            .unwrap_or_default();
        for (k, expr) in want.iter().flatten() {
            let def = defs.iter().find(|d| d.id == *k);
            let got = data
                .get(k)
                .and_then(|d| from_data(d, def.map(|d| d.kind), def.and_then(|d| d.unit.as_deref())));
            let w = match run {
                Some(key) => self.eval_run(home, now, key, expr, false).0,
                None => self.eval_free(home, now, expr, None, false).0,
            };
            match (got, w) {
                (Some(g), Some(w)) if equal(&g, &w) == Some(true) => {}
                _ => return false,
            }
        }
        true
    }

    /// A person's presence or the household changed. The home already
    /// shows the new state.
    pub fn on_presence(&mut self, home: &dyn Home, now: i64, input: &PresenceInput) {
        let (person, change, cause) = match input {
            PresenceInput::Person {
                person,
                change,
                cause,
                ..
            } => (Some(person.as_str()), Some(*change), cause.as_ref()),
            PresenceInput::Household {
                person,
                change,
                cause,
                ..
            } => (person.as_deref(), Some(*change), cause.as_ref()),
            PresenceInput::HomeMode { cause, .. } => (None, None, cause.as_ref()),
            PresenceInput::Other => (None, None, None),
        };
        let matches = |w: &When| match (input, change) {
            (PresenceInput::Person { person, zone, .. }, Some(c)) => {
                presence_matches(home, w, person, c, zone.as_deref())
            }
            (PresenceInput::Household { from, to, .. }, Some(c)) => household_matches(w, *from, *to, c),
            (PresenceInput::HomeMode { from, to, .. }, _) => mode_matches(w, *from, *to),
            _ => false,
        };
        let modes = match input {
            PresenceInput::HomeMode { from, to, .. } => Some((*from, *to)),
            _ => None,
        };
        let facts_for = |id: &str| {
            let mut extra = Map::new();
            if let Some((from, to)) = modes {
                extra.insert("home_mode".into(), json!(to.as_str()));
                return Facts {
                    id: Some(id.to_owned()),
                    at: now,
                    value: Some(Val::Opt(to.as_str().into())),
                    previous: Some(Val::Opt(from.as_str().into())),
                    extra,
                    ..Facts::default()
                };
            }
            let zone = match input {
                PresenceInput::Person { zone, .. } => zone.as_deref(),
                _ => None,
            };
            if let Some(z) = zone {
                extra.insert("zone".into(), json!(z));
            }
            if let Some(c) = change {
                if zone.is_none() {
                    extra.insert("at_home".into(), json!(c != PresenceChange::Leaves));
                }
                extra.insert("change".into(), json!(c.as_str()));
                if c == PresenceChange::Arrives
                    && zone.is_none()
                    && let Some(p) = person
                {
                    extra.insert("arrival".into(), json!(p));
                }
            }
            Facts {
                id: Some(id.to_owned()),
                at: now,
                person: person.map(str::to_owned),
                extra,
                ..Facts::default()
            }
        };
        let subs = if change.is_some() || modes.is_some() {
            self.index.presence_trigs.clone()
        } else {
            Vec::new()
        };
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                        continue;
                    };
                    let Document::Rule(r) = doc.as_ref() else { continue };
                    let t = &r.when[ti];
                    if matches(&t.what) {
                        self.fire(home, now, &rule, i, facts_for(&t.id), cause.cloned());
                    }
                }
                Sub::Run(key, fi) => {
                    let Some(t) = self.waiting_trigger(key, fi) else {
                        continue;
                    };
                    if matches(&t.what) {
                        self.wait_for_done(home, now, key, fi, facts_for(&t.id));
                    }
                }
            }
        }
        let readers = self.index.presence.clone();
        for sub in readers {
            match sub {
                Sub::Trig(rule, i) => self.reeval_trigger(home, now, &rule, i, None),
                Sub::Run(key, fi) => self.reeval_run(home, now, key, fi),
            }
        }
        self.pump(home, now);
    }

    /// The core started; a module failed or recovered; a device became
    /// unavailable or available again.
    pub fn on_system(&mut self, home: &dyn Home, now: i64, what: SystemEvent) {
        if what == SystemEvent::Started {
            self.cal_started(home, now);
        }
        let (kind, module, device) = match &what {
            SystemEvent::Started => (SystemKind::Started, None, None),
            SystemEvent::ModuleFailed(m) => (SystemKind::ModuleFailed, Some(m.as_str()), None),
            SystemEvent::ModuleRecovered(m) => (SystemKind::ModuleRecovered, Some(m.as_str()), None),
            SystemEvent::DeviceUnavailable(d) => (SystemKind::DeviceUnavailable, None, Some(d.as_str())),
            SystemEvent::DeviceAvailable(d) => (SystemKind::DeviceAvailable, None, Some(d.as_str())),
            SystemEvent::DeviceLeft(d) => (SystemKind::DeviceLeft, None, Some(d.as_str())),
        };
        let matches = |w: &When| {
            let When::System {
                event,
                module: m,
                device: d,
            } = w
            else {
                return false;
            };
            *event == kind
                && m.as_deref().is_none_or(|m| Some(m) == module)
                && d.as_deref().is_none_or(|d| Some(d) == device)
        };
        let facts_for = |id: &str| {
            let mut extra = Map::new();
            extra.insert("system".into(), json!(kind));
            if let Some(m) = module {
                extra.insert("module".into(), json!(m));
            }
            Facts {
                id: Some(id.to_owned()),
                at: now,
                device: device.map(str::to_owned),
                device_name: device.and_then(|d| home.device(d)).map(|d| d.name),
                extra,
                ..Facts::default()
            }
        };
        let subs = self.index.system.clone();
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                        continue;
                    };
                    let Document::Rule(r) = doc.as_ref() else { continue };
                    let t = &r.when[ti];
                    if matches(&t.what) {
                        self.fire(home, now, &rule, i, facts_for(&t.id), None);
                    }
                }
                Sub::Run(key, fi) => {
                    if let Some(t) = self.waiting_trigger(key, fi)
                        && matches(&t.what)
                    {
                        self.wait_for_done(home, now, key, fi, facts_for(&t.id));
                    }
                }
            }
        }
        self.pump(home, now);
    }

    /// A request arrived at `/api/v1/webhooks/<id>`. True if a rule or a
    /// waiting run listens for it.
    pub fn on_webhook(&mut self, home: &dyn Home, now: i64, webhook: &str, body: &Value) -> bool {
        let Some(subs) = self.index.webhooks.get(webhook).cloned() else {
            return false;
        };
        let facts_for = |id: &str| {
            let mut extra = Map::new();
            let text = body.to_string();
            if !body.is_null() && text.len() <= WEBHOOK_BODY_TRACED {
                extra.insert("body".into(), body.clone());
            }
            Facts {
                id: Some(id.to_owned()),
                at: now,
                extra,
                ..Facts::default()
            }
        };
        for sub in subs {
            match sub {
                Sub::Trig(rule, i) => {
                    let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                        continue;
                    };
                    let Document::Rule(r) = doc.as_ref() else { continue };
                    let id = r.when[ti].id.clone();
                    self.fire(home, now, &rule, i, facts_for(&id), None);
                }
                Sub::Run(key, fi) => {
                    if let Some(t) = self.waiting_trigger(key, fi) {
                        self.wait_for_done(home, now, key, fi, facts_for(&t.id));
                    }
                }
            }
        }
        self.pump(home, now);
        true
    }

    /// A command's operation ended.
    pub fn on_command_outcome(
        &mut self,
        home: &dyn Home,
        now: i64,
        op: &str,
        outcome: Outcome,
        evidence: Option<&str>,
    ) {
        self.on_command_result(home, now, op, outcome, evidence, None);
    }

    /// A command's operation ended, with what a confirmed command gave back
    /// (the core's `result`): an AI model's answer goes to the step that
    /// asked.
    pub fn on_command_result(
        &mut self,
        home: &dyn Home,
        now: i64,
        op: &str,
        outcome: Outcome,
        evidence: Option<&str>,
        result: Option<&BTreeMap<String, Data>>,
    ) {
        let Some((key, fi)) = self.ops.remove(op) else {
            return;
        };
        // The core left the command out for the person behind the run.
        if outcome == Outcome::Failed && evidence.is_some_and(|e| e.starts_with("not_allowed")) {
            self.left_out(key);
        }
        let mut all = false;
        if let Some(Wait::Outcome { ops, .. }) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .map(|f| &mut f.wait)
        {
            if let Some(o) = ops.iter_mut().find(|o| o.op == op) {
                o.outcome = Some(outcome);
                o.evidence = evidence.map(str::to_owned);
                o.answer = ask_ai::answer_of(&o.capability, result)
                    .or_else(|| web_request::answer_of(&o.capability, result));
            }
            all = ops.iter().all(|o| o.outcome.is_some());
        }
        if all {
            self.finish_outcome(home, now, key, fi);
        }
        self.pump(home, now);
    }

    /// The core changed a command on its way out for the home's quiet hours
    /// (`change` as the API's `Operation.quiet_hours`): the run's trace says
    /// so when the command's outcome comes. A command the run does not wait
    /// for keeps it in the activity log only.
    pub fn on_command_changed(&mut self, op: &str, change: Value) {
        let Some((key, fi)) = self.ops.get(op).copied() else {
            return;
        };
        if let Some(Wait::Outcome { ops, .. }) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .map(|f| &mut f.wait)
            && let Some(o) = ops.iter_mut().find(|o| o.op == op)
        {
            o.quiet_hours = Some(change);
        }
    }

    /// A person pressed a notification's button (`action` is its id), or
    /// dismissed it (`dismissed`), and the core does not say who: an answer
    /// then makes the run's person one who can no longer be found, with no
    /// right ([`Engine::on_answer_by`]).
    pub fn on_answer(&mut self, home: &dyn Home, now: i64, notification: &str, action: &str) {
        self.on_answer_by(home, now, notification, action, None);
    }

    /// A person pressed a notification's button, or dismissed it, and `by`
    /// is who (docs/contracts/rules.md, "Notifications"). An answer that a
    /// `notify`'s wait takes makes whoever gave it the run's person from
    /// then on, named by the rule when the notification was sent to them; a
    /// routine's button runs its routine with the person who pressed it as
    /// its person. Dismissing gives no answer and no person.
    pub fn on_answer_by(
        &mut self,
        home: &dyn Home,
        now: i64,
        notification: &str,
        action: &str,
        by: Option<&Answerer>,
    ) {
        if let Some(routine) = action.strip_prefix("routine.") {
            let known = self
                .buttons
                .iter()
                .any(|(n, acts)| n == notification && acts.iter().any(|(a, _)| a == action));
            if known {
                let cause = Cause {
                    by: CauseBy::Person,
                    id: by.map(|b| b.person.clone()),
                    parent: Some(notification.to_owned()),
                };
                let carry = Carry {
                    behind: Some(match by {
                        Some(b) => RunPerson {
                            person: Some(b.person.clone()),
                            at_home: b.at_home,
                            named: false,
                        },
                        None => RunPerson::lost(),
                    }),
                    ..Carry::default()
                };
                let _ = self.try_run_carry(home, now, DocKind::Routine, routine, cause, carry);
            }
        }
        if let Some((key, fi)) = self.answers.remove(notification) {
            let is_answer = action != "dismissed" && !action.starts_with("routine.");
            // Being among the people it was sent to names them.
            let named = by.is_some_and(|b| {
                self.runs.get(&key).and_then(|r| r.top(fi)).is_some_and(|(s, _)| {
                    matches!(&s.what, Do::Notify { to, .. } if recipients(home, to).contains(&b.person))
                })
            });
            let mut target: Option<(String, Option<usize>)> = None;
            if let Some(run) = self.runs.get_mut(&key)
                && let Some(f) = run.fibers.get_mut(fi as usize)
                && let Wait::Answer { var, trace, .. } = &f.wait
            {
                let var = var.clone();
                let trace = *trace;
                if is_answer {
                    run.behind = Some(match by {
                        Some(b) => RunPerson {
                            person: Some(b.person.clone()),
                            at_home: b.at_home,
                            named,
                        },
                        None => RunPerson::lost(),
                    });
                }
                if let Some(v) = &var {
                    if is_answer {
                        let declared_text = run_var_is_text(&run.doc, v);
                        let val = if declared_text {
                            Val::Text(action.to_owned())
                        } else {
                            Val::Opt(action.to_owned())
                        };
                        run.vars.insert(v.clone(), val);
                    } else {
                        run.vars.remove(v);
                    }
                }
                target = Some((action.to_owned(), trace));
            }
            if let Some((action, trace)) = target {
                let note = match by {
                    Some(b) if is_answer => format!("answer: {action}, by {}", b.person),
                    _ => format!("answer: {action}"),
                };
                self.trace_end(key, trace, now, "answered", Some(note));
                self.resume(key, fi);
            }
            self.push_output(Output::NotifyWaitOver {
                id: notification.to_owned(),
                answer: Some(action.to_owned()),
            });
        }
        self.pump(home, now);
    }

    /// Whether a run waits for an answer to this notification.
    pub fn waits_on(&self, notification: &str) -> bool {
        self.answers.contains_key(notification)
    }

    /// Timers that are due: delays, waits and their limits, `for`, time
    /// and sun triggers, moments a condition compares with.
    pub fn tick(&mut self, home: &dyn Home, now: i64) {
        for _ in 0..TIMERS_PER_TICK {
            let Some((&(t, seq), _)) = self.timers.first_key_value() else {
                break;
            };
            if t > now {
                break;
            }
            let Some(timer) = self.timers.remove(&(t, seq)) else {
                break;
            };
            match timer {
                Timer::Trig(rule, i) => {
                    if let Some(v) = self.trig_timers.get_mut(&(rule.clone(), i)) {
                        v.retain(|k| *k != (t, seq));
                    }
                    self.wake_trigger(home, now, &rule, i);
                }
                Timer::Run(key, fi) => {
                    if let Some(v) = self.run_timers.get_mut(&(key, fi)) {
                        v.retain(|k| *k != (t, seq));
                    }
                    self.wake_run(home, now, key, fi);
                }
            }
            self.pump(home, now);
        }
        self.prune_skips(now);
    }

    /// Runs a routine, applies a scene, or runs a rule's steps without its
    /// triggers and condition. `dry` evaluates against the live home and
    /// sends nothing. Gives the run's id.
    #[allow(clippy::too_many_arguments)]
    pub fn run_now(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        args: Option<&Value>,
        dry: bool,
        cause: Cause,
    ) -> Result<String, String> {
        self.try_run(home, now, kind, id, args, dry, cause, None, &[], &[])
    }

    /// As [`Engine::run_now`], and: `from` starts at that step, as if the
    /// steps before it had run, and goes on after the steps it is in;
    /// `pretend` gives values a dry run reads as if devices reported them.
    #[allow(clippy::too_many_arguments)]
    pub fn try_run(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        args: Option<&Value>,
        dry: bool,
        cause: Cause,
        from: Option<&str>,
        pretend: &[Pretend],
        steps: &[PretendStep],
    ) -> Result<String, String> {
        self.try_run_with(
            home,
            now,
            kind,
            id,
            args,
            dry,
            cause,
            from,
            pretend,
            steps,
            Carry::default(),
        )
    }

    /// Runs a routine for a person who pressed its button: with them as the
    /// run's person.
    fn try_run_carry(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        cause: Cause,
        carry: Carry,
    ) -> Result<String, String> {
        self.try_run_with(home, now, kind, id, None, false, cause, None, &[], &[], carry)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_run_with(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        args: Option<&Value>,
        dry: bool,
        cause: Cause,
        from: Option<&str>,
        pretend: &[Pretend],
        steps: &[PretendStep],
        carry: Carry,
    ) -> Result<String, String> {
        if (!pretend.is_empty() || !steps.is_empty()) && !dry {
            return Err("pretended values are only for a dry run".into());
        }
        let Some(e) = self.docs.get(&(kind, id.to_owned())) else {
            return Err(format!("there is no {} {id}", kind.as_str()));
        };
        if let Some(p) = e.problems.iter().find(|p| p.code.breaks()) {
            return Err(format!(
                "{id} has problems and does not run: {} {}",
                p.at, p.message
            ));
        }
        let Some(doc) = e.doc.clone() else {
            return Err(format!("{id} cannot be read"));
        };
        if kind == DocKind::Recipe {
            return Err("a recipe does not run: make a rule from it".into());
        }
        if !dry && matches!(doc.as_ref(), Document::Rule(r) if r.archived) {
            return Err(format!(
                "{id} is archived and does not run: take it out of the archive first"
            ));
        }
        let args = match doc.as_ref() {
            Document::Routine(r) => self.routine_args(home, now, r, args, &cause)?,
            _ => BTreeMap::new(),
        };
        let lineage = cause
            .parent
            .as_deref()
            .and_then(|p| self.lineage_of(p))
            .unwrap_or_default();
        let mut extra = Map::new();
        extra.insert("by".into(), json!(cause.by));
        if let Some(i) = &cause.id {
            extra.insert("by_id".into(), json!(i));
        }
        // Run by a person by hand: their own command, which quiet hours leave
        // as it is, and so do the routines it runs.
        if cause.by == CauseBy::Person {
            extra.insert(BY_HAND.into(), json!(true));
        }
        let facts = Facts {
            at: now,
            extra,
            ..Facts::default()
        };
        let stack = match from {
            Some(step) => Some(stack_to(&doc, step).ok_or_else(|| format!("there is no step {step}"))?),
            None => None,
        };
        if let Some(s) = steps.iter().find(|s| stack_to(&doc, &s.step).is_none()) {
            return Err(format!(
                "pretended outcome for a step it does not have: {}",
                s.step
            ));
        }
        let started = self.start_doc_run(
            home, now, kind, id, doc, facts, lineage, None, dry, args, None, carry,
        );
        if let Start::Started(run) = &started
            && let Some(r) = self.runs.values_mut().find(|r| &r.id == run)
        {
            for p in pretend {
                r.pretend
                    .insert(vkey(&p.device, &p.part, &p.capability, &p.value), p.data.clone());
            }
            for s in steps {
                r.pretend_steps.insert(s.step.clone(), s.outcome.clone());
            }
            if let (Some(stack), Some(root)) = (stack, r.fibers.first_mut()) {
                root.stack = stack;
            }
        }
        self.pump(home, now);
        Ok(match started {
            Start::Started(run) | Start::Queued(run) | Start::Ignored(run) => run,
        })
    }

    /// A routine's arguments as given: an expression is worked out as the
    /// person who runs it by hand reads lists and calendars, and as nobody
    /// otherwise.
    fn routine_args(
        &mut self,
        home: &dyn Home,
        now: i64,
        r: &doc::Routine,
        args: Option<&Value>,
        cause: &Cause,
    ) -> Result<BTreeMap<String, Val>, String> {
        let asker = if cause.by == CauseBy::Person {
            cause.id.as_deref().map(Reader::person)
        } else {
            None
        };
        let mut out = BTreeMap::new();
        let obj = match args {
            None | Some(Value::Null) => return Ok(out),
            Some(Value::Object(m)) => m,
            Some(_) => return Err("args must be an object".into()),
        };
        let params = r.parameters.as_deref().unwrap_or(&[]);
        for (k, v) in obj {
            let Some(p) = params.iter().find(|p| p.name == *k) else {
                return Err(format!("{} has no parameter {k}", r.id));
            };
            let want = var_type(p.ty, p.unit.as_deref());
            let val = match doc::parse_expr(v) {
                Ok(e) => self.eval_free_as(home, now, &e, None, false, asker.as_ref()).0,
                Err(_) => plain_value(v, &want, p.unit.as_deref()),
            };
            match val {
                Some(val) if fits(&val, &want) => {
                    out.insert(k.clone(), val);
                }
                _ => return Err(format!("{k} must be {}", describe_ty(&want))),
            }
        }
        for p in params {
            if p.initial.is_none() && !out.contains_key(&p.name) {
                return Err(format!("{} needs {}", r.id, p.name));
            }
        }
        Ok(out)
    }

    // --- firing and modes

    /// Whether the home's quiet hours leave a run's commands and
    /// notifications as they are: a person started it, or the run before it
    /// that started it, by hand (a scene applied, a routine run, a rule run
    /// now: their own command); or it, or a run before it, is of a rule that
    /// ignores them.
    fn ignores_quiet_hours(&self, run: &Run) -> bool {
        let rule_ignores = |d: &Document| matches!(d, Document::Rule(r) if r.ignores_quiet_hours());
        run.facts.extra.contains_key(BY_HAND)
            || rule_ignores(&run.doc)
            || run.lineage.iter().any(|l| {
                l.strip_prefix("rules/")
                    .and_then(|id| self.docs.get(&(DocKind::Rule, id.to_owned()))?.doc.as_deref())
                    .is_some_and(rule_ignores)
            })
    }

    /// The lineage of the run a cause names (with or without the mark of a
    /// person).
    fn lineage_of(&self, cause_run: &str) -> Option<Vec<String>> {
        let run_id = run_of_cause(cause_run);
        if let Some(k) = self.run_ids.get(run_id) {
            return self.runs.get(k).map(|r| r.lineage.clone());
        }
        self.ended
            .iter()
            .rev()
            .find(|e| e.id == run_id)
            .map(|e| e.lineage.clone())
    }

    /// The person behind the run a cause names, as a rule its change starts
    /// carries them (docs/contracts/rules.md, "The person behind a run"). A
    /// cause without [`PERSON_CAUSE_MARK`] has nobody behind it. With it,
    /// the run is looked for among the runs in progress, then among those
    /// that ended lately, and its person taken; a run that can no longer be
    /// found is a person who is lost, with no right. The naming does not
    /// carry over.
    fn person_of_cause(&self, cause: Option<&Cause>) -> Option<RunPerson> {
        let parent = cause?.parent.as_deref()?;
        if !cause_has_person(parent) {
            return None;
        }
        let run = run_of_cause(parent);
        let found = match self.run_ids.get(run).and_then(|k| self.runs.get(k)) {
            Some(r) => r.behind.clone(),
            None => self
                .ended
                .iter()
                .rev()
                .find(|e| e.id == run)
                .and_then(|e| e.behind.clone()),
        };
        let mut b = found.unwrap_or_else(RunPerson::lost);
        b.named = false;
        Some(b)
    }

    fn fire(&mut self, home: &dyn Home, now: i64, rule: &str, trig: u8, facts: Facts, cause: Option<Cause>) {
        if self.held {
            return;
        }
        self.fire_carry(home, now, rule, trig, facts, cause, Carry::default());
    }

    /// The `for`s that began counting again at the start, before the kept
    /// runs and the ring of ended runs came back, read their cause again
    /// now, as a change that arrives after a restart is read.
    fn resolve_pending_again(&mut self) {
        // One entry for each counting `for` of the home's rules, which the
        // trigger states already bound.
        let mut found: Vec<PendingAt> = Vec::new();
        for (k, e) in &self.docs {
            for (i, s) in e.trig.iter().enumerate() {
                let marked = |p: &Pending| {
                    p.cause
                        .clone()
                        .filter(|c| c.parent.as_deref().is_some_and(cause_has_person))
                };
                if let Some(c) = s.pending.as_ref().and_then(marked) {
                    found.push((k.clone(), i, None, c));
                }
                for (part, p) in &s.parts {
                    if let Some(c) = marked(p) {
                        found.push((k.clone(), i, Some(part.clone()), c));
                    }
                }
            }
        }
        for (k, i, part, c) in found {
            let behind = self.person_of_cause(Some(&c));
            let Some(s) = self.docs.get_mut(&k).and_then(|e| e.trig.get_mut(i)) else {
                continue;
            };
            let p = match &part {
                None => s.pending.as_mut(),
                Some(part) => s.parts.get_mut(part),
            };
            if let Some(p) = p {
                p.behind = behind;
            }
        }
    }

    /// Fires a rule whose `for` has lasted: with the person it worked out
    /// when the change arrived, not read again from its cause.
    fn fire_pending(&mut self, home: &dyn Home, now: i64, rule: &str, trig: u8, facts: Facts, p: &Pending) {
        if self.held {
            return;
        }
        let carry = Carry {
            behind: p.behind.clone(),
            resolved: true,
            ..Carry::default()
        };
        self.fire_carry(home, now, rule, trig, facts, p.cause.clone(), carry);
    }

    /// Fires a rule with what its run starts with besides its facts; true
    /// when a run started or waits its turn.
    #[allow(clippy::too_many_arguments)]
    fn fire_carry(
        &mut self,
        home: &dyn Home,
        now: i64,
        rule: &str,
        _trig: u8,
        mut facts: Facts,
        cause: Option<Cause>,
        mut carry: Carry,
    ) -> bool {
        // A rule started by a change of a run that had a person behind it
        // has that person too, also after the run ended; one that can no
        // longer be found is a person with no right.
        if carry.behind.is_none() && !carry.resolved {
            carry.behind = self.person_of_cause(cause.as_ref());
        }
        // A rule started by a change that a run started by an arrival made
        // keeps the arrival, so that what it opens waits for that person too.
        if !facts.extra.contains_key("arrival")
            && let Some(a) = cause
                .as_ref()
                .and_then(|c| c.parent.as_deref())
                .and_then(|p| self.run_ids.get(run_of_cause(p)))
                .and_then(|k| self.runs.get(k))
                .and_then(|r| r.facts.extra.get("arrival").cloned())
        {
            facts.extra.insert("arrival".into(), a);
        }
        let Some(e) = self.docs.get(&(DocKind::Rule, rule.to_owned())) else {
            return false;
        };
        if crate::breaks(&e.problems) {
            return false;
        }
        let Some(doc) = e.doc.clone() else { return false };
        let Document::Rule(r) = doc.as_ref() else {
            return false;
        };
        if !r.enabled {
            return false;
        }
        if let Some(why) = self.paused.clone() {
            self.ignored(now, DocKind::Rule, rule, &facts, None, &why);
            return false;
        }
        // A rule that uses a device of another home does not start while
        // that home cannot be reached; its trace says which.
        for link in self.depends_on(DocKind::Rule, rule) {
            if let Some((false, name)) = home.other_home_state(&link) {
                let why = format!("{name} cannot be reached");
                self.ignored(now, DocKind::Rule, rule, &facts, None, &why);
                return false;
            }
        }
        let me = format!("rules/{rule}");
        let mut lineage = Vec::new();
        if let Some(c) = &cause {
            let parent = c.parent.as_deref().and_then(|p| self.lineage_of(p));
            let own = (c.by == CauseBy::Rule && c.id.as_deref() == Some(rule))
                || parent.as_ref().is_some_and(|l| l.contains(&me));
            if own {
                self.ignored(
                    now,
                    DocKind::Rule,
                    rule,
                    &facts,
                    None,
                    "the change that started it was caused by this rule's own run",
                );
                return false;
            }
            if let Some(l) = parent {
                if l.len() >= self.limits.chain {
                    let why = format!(
                        "it was caused by a chain of {} rules and routines, the most there may be",
                        l.len()
                    );
                    self.ignored(now, DocKind::Rule, rule, &facts, None, &why);
                    return false;
                }
                lineage = l;
            }
        }
        // Variables start before the condition, which may read them.
        let reader = self.reader_of(DocKind::Rule, rule);
        let mut vars = BTreeMap::new();
        for v in r.variables.iter().flatten() {
            if let Some(init) = &v.initial {
                let tz = home.time_zone();
                let mut ctx = Ctx::new(home, now, &tz, &mut self.rng, self.limits.eval_budget);
                ctx.facts = Some(&facts);
                ctx.vars = Some(&vars);
                ctx.reader = Some(&reader);
                let val = eval(&mut ctx, init, &mut String::new()).v;
                if let Some(val) = val {
                    vars.insert(v.name.clone(), val);
                }
            }
        }
        let condition = match &r.condition {
            None => None,
            Some(c) => {
                let mut values = BTreeMap::new();
                let tz = home.time_zone();
                let mut ctx = Ctx::new(home, now, &tz, &mut self.rng, self.limits.eval_budget);
                ctx.facts = Some(&facts);
                ctx.vars = Some(&vars);
                ctx.reader = Some(&reader);
                ctx.record = Some(&mut values);
                let result = eval_bool(&mut ctx, c, &mut String::new());
                Some(TraceCondition { result, values })
            }
        };
        if let Some(c) = &condition
            && c.result != Some(true)
        {
            // Recorded, but not a run: no outputs, and `last_run` stays.
            let mut trace = Trace {
                run: ids::new("op_run_"),
                started: now,
                ended: Some(now),
                result: "finished".into(),
                dry: false,
                replay: self.replay,
                trigger: TraceTrigger {
                    id: facts.id.clone(),
                    facts: facts.to_json(),
                },
                condition: condition.clone(),
                steps: Vec::new(),
                stopped_by: None,
            };
            let note = if c.result.is_none() {
                "the condition had no result, so it did not hold"
            } else {
                "the condition did not hold"
            };
            trace.trigger.facts.insert("note".into(), json!(note));
            self.keep_trace(DocKind::Rule, rule, trace);
            return false;
        }
        // At most once every so long: a start that comes sooner is left out, and its trace says so.
        if let (Some(cd), Some(last)) = (
            r.cooldown.as_ref().and_then(doc::Dur::ms),
            self.docs
                .get(&(DocKind::Rule, rule.to_owned()))
                .and_then(|e| e.last_run),
        ) && now - last < cd
        {
            let why = format!(
                "it ran {} ago, and runs at most once every {}",
                crate::value::duration_words(now - last),
                crate::value::duration_words(cd)
            );
            self.ignored(now, DocKind::Rule, rule, &facts, condition, &why);
            return false;
        }
        let started = self.start_doc_run(
            home,
            now,
            DocKind::Rule,
            rule,
            doc.clone(),
            facts,
            lineage,
            condition,
            false,
            vars,
            None,
            carry,
        );
        matches!(started, Start::Started(_) | Start::Queued(_))
    }

    fn keep_trace(&mut self, kind: DocKind, id: &str, trace: Trace) {
        let max = self.limits.traces;
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            e.traces.push_front(trace);
            e.traces.truncate(max);
        }
    }

    /// Records a trigger that did not start a run. Repeats of the same
    /// reason in a row are counted in one trace (`times`).
    fn ignored(
        &mut self,
        now: i64,
        kind: DocKind,
        id: &str,
        facts: &Facts,
        condition: Option<TraceCondition>,
        why: &str,
    ) -> String {
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned()))
            && let Some(front) = e.traces.front_mut()
            && front.result == "ignored"
            && front.trigger.id == facts.id
            && front.trigger.facts.get("note").and_then(Value::as_str) == Some(why)
        {
            let times = front
                .trigger
                .facts
                .get("times")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                + 1;
            front.trigger.facts.insert("times".into(), json!(times));
            front.ended = Some(now);
            return front.run.clone();
        }
        let run = ids::new("op_run_");
        let mut tf = facts.to_json();
        tf.insert("note".into(), json!(why));
        let trace = Trace {
            run: run.clone(),
            started: now,
            ended: Some(now),
            result: "ignored".into(),
            dry: false,
            replay: self.replay,
            trigger: TraceTrigger {
                id: facts.id.clone(),
                facts: tf,
            },
            condition,
            steps: Vec::new(),
            stopped_by: None,
        };
        self.keep_trace(kind, id, trace);
        self.push_output(Output::RunStarted {
            kind,
            id: id.to_owned(),
            run: run.clone(),
            at: now,
            dry: false,
        });
        self.push_output(Output::RunEnded {
            kind,
            id: id.to_owned(),
            run: run.clone(),
            at: now,
            result: "ignored".into(),
        });
        run
    }

    fn push_output(&mut self, o: Output) -> bool {
        if self.outputs.len() >= self.limits.outputs {
            return false;
        }
        self.outputs.push(o);
        true
    }

    /// Runs of a document; `dry` ones too when `all`.
    fn runs_of(&self, kind: DocKind, id: &str, all: bool) -> Vec<u64> {
        self.runs
            .iter()
            .filter(|(_, r)| r.kind == kind && r.doc_id == id && (all || !r.dry))
            .map(|(k, _)| *k)
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn start_doc_run(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        doc: Arc<Document>,
        facts: Facts,
        lineage: Vec<String>,
        condition: Option<TraceCondition>,
        dry: bool,
        args: BTreeMap<String, Val>,
        parent: Option<(u64, u16)>,
        carry: Carry,
    ) -> Start {
        let parent: Option<(String, u16)> =
            parent.and_then(|(k, f)| self.runs.get(&k).map(|r| (r.id.clone(), f)));
        if !dry {
            let mode = doc
                .mode()
                .map_or_else(|| calendar::default_mode(&doc), |m| m.kind);
            let max = doc.mode().and_then(|m| m.max).unwrap_or(10) as usize;
            let running = self.runs_of(kind, id, false);
            match mode {
                ModeKind::Ignore if !running.is_empty() => {
                    return Start::Ignored(self.ignored(
                        now,
                        kind,
                        id,
                        &facts,
                        condition,
                        "it was still running (mode ignore)",
                    ));
                }
                ModeKind::Restart => {
                    for k in running {
                        self.end_run(home, now, k, "stopped", Some("restarted by a new trigger".into()));
                    }
                }
                ModeKind::Queue if !running.is_empty() => {
                    let full = self
                        .docs
                        .get(&(kind, id.to_owned()))
                        .is_none_or(|e| e.queue.len() >= max);
                    if full {
                        let why = format!("{max} runs were already waiting (mode queue)");
                        return Start::Ignored(self.ignored(now, kind, id, &facts, condition, &why));
                    }
                    let run_id = ids::new("op_run_");
                    if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
                        e.queue.push_back(Queued {
                            run_id: run_id.clone(),
                            facts,
                            lineage,
                            condition,
                            args,
                            parent,
                            behind: carry.behind,
                            mark: carry.mark,
                            message: carry.message,
                        });
                    }
                    return Start::Queued(run_id);
                }
                ModeKind::Parallel if running.len() >= max => {
                    let why = format!("{max} runs were already in progress (mode parallel)");
                    return Start::Ignored(self.ignored(now, kind, id, &facts, condition, &why));
                }
                _ => {}
            }
        }
        if self.runs.len() >= self.limits.runs {
            let why = format!(
                "{} runs were in progress in the home, the most there may be",
                self.runs.len()
            );
            return Start::Ignored(self.ignored(now, kind, id, &facts, condition, &why));
        }
        let run_id = ids::new("op_run_");
        self.create_run(
            home,
            now,
            kind,
            id,
            doc,
            run_id.clone(),
            facts,
            lineage,
            condition,
            dry,
            args,
            parent,
            carry,
        );
        Start::Started(run_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn create_run(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        doc: Arc<Document>,
        run_id: String,
        facts: Facts,
        mut lineage: Vec<String>,
        condition: Option<TraceCondition>,
        dry: bool,
        args: BTreeMap<String, Val>,
        parent: Option<(String, u16)>,
        carry: Carry,
    ) -> u64 {
        let key = self.next_key;
        self.next_key += 1;
        lineage.push(format!("{}/{id}", kind.plural()));
        let excess = lineage.len().saturating_sub(self.limits.chain);
        lineage.drain(..excess);
        // Parameters from the arguments, then every other initial value.
        let mut vars = args;
        let decls: Vec<&doc::Variable> = match doc.as_ref() {
            Document::Rule(r) => r.variables.iter().flatten().collect(),
            Document::Routine(r) => r
                .parameters
                .iter()
                .flatten()
                .chain(r.variables.iter().flatten())
                .collect(),
            _ => Vec::new(),
        };
        for v in decls {
            if vars.contains_key(&v.name) {
                continue;
            }
            if let Some(init) = &v.initial {
                let tz = home.time_zone();
                let mut ctx = Ctx::new(home, now, &tz, &mut self.rng, self.limits.eval_budget);
                ctx.facts = Some(&facts);
                ctx.vars = Some(&vars);
                let val = eval(&mut ctx, init, &mut String::new()).v;
                if let Some(val) = val {
                    vars.insert(v.name.clone(), val);
                }
            }
        }
        let trace = Trace {
            run: run_id.clone(),
            started: now,
            ended: None,
            result: "running".into(),
            dry,
            replay: self.replay,
            trigger: TraceTrigger {
                id: facts.id.clone(),
                facts: facts.to_json(),
            },
            condition,
            steps: Vec::new(),
            stopped_by: None,
        };
        let is_scene = kind == DocKind::Scene;
        // A routine that a kept run runs is kept with it.
        let kept = !dry
            && parent
                .as_ref()
                .and_then(|(pid, _)| self.run_ids.get(pid))
                .and_then(|k| self.runs.get(k))
                .is_some_and(|p| p.kept);
        let root = Fiber {
            stack: if is_scene {
                Vec::new()
            } else {
                vec![Frame {
                    path: Vec::new(),
                    idx: 0,
                    rep: None,
                }]
            },
            wait: Wait::Ready,
            parent: None,
            done: false,
            attempt: 0,
            again: Vec::new(),
            lane: None,
        };
        let run = Run {
            id: run_id.clone(),
            kind,
            doc_id: id.to_owned(),
            doc,
            dry,
            lineage,
            vars,
            facts,
            fibers: vec![root],
            steps_run: 0,
            trace,
            problems: false,
            parent: parent.clone(),
            children: Vec::new(),
            untraced: 0,
            stop_after: None,
            pretend: BTreeMap::new(),
            pretend_steps: BTreeMap::new(),
            behind: carry.behind,
            mark: carry.mark,
            message: carry.message,
            sent: BTreeMap::new(),
            passes: BTreeMap::new(),
            redo: BTreeMap::new(),
            kept,
            reader: self.reader_of(kind, id),
            cal_texts: Vec::new(),
            cal_reads: Vec::new(),
            step_reads: Vec::new(),
            list_reads: Vec::new(),
            step_lists: Vec::new(),
            took: Vec::new(),
        };
        self.runs.insert(key, run);
        self.run_ids.insert(run_id.clone(), key);
        if let Some((pid, pfi)) = parent
            && let Some(pk) = self.run_ids.get(&pid).copied()
            && let Some(p) = self.runs.get_mut(&pk)
        {
            p.children.push(run_id.clone());
            if let Some(f) = p.fibers.get_mut(pfi as usize)
                && let Wait::Routine { child, .. } = &mut f.wait
            {
                *child = Some(run_id.clone());
            }
        }
        if !dry && let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            e.last_run = Some(now);
        }
        self.push_output(Output::RunStarted {
            kind,
            id: id.to_owned(),
            run: run_id,
            at: now,
            dry,
        });
        if is_scene {
            let t = self.trace_start(key, "apply", now);
            match self.exec_scene(home, now, key, 0, t, id, None, false) {
                Flow::Next | Flow::Pushed => self.ready.push_back((key, 0)),
                Flow::Wait | Flow::Ended => {}
            }
        } else {
            self.ready.push_back((key, 0));
        }
        key
    }

    /// Stops runs of a rule or routine in progress for a person or another
    /// run (`by`): one run (`run`), or every one and those waiting their
    /// turn, but never `except` (the run that asks). Gives how many
    /// stopped; each one's trace says who stopped it (`stopped_by`).
    #[allow(clippy::too_many_arguments)]
    pub fn stop(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        run: Option<&str>,
        by: &Cause,
        except: Option<&str>,
    ) -> usize {
        let n = self.stop_some(home, now, kind, id, run, by, except);
        self.pump(home, now);
        n
    }

    /// As [`Engine::stop`], without going on with the runs that are ready:
    /// for a step, whose run goes on by itself.
    #[allow(clippy::too_many_arguments)]
    fn stop_some(
        &mut self,
        home: &dyn Home,
        now: i64,
        kind: DocKind,
        id: &str,
        run: Option<&str>,
        by: &Cause,
        except: Option<&str>,
    ) -> usize {
        let keys: Vec<u64> = self
            .runs_of(kind, id, true)
            .into_iter()
            .filter(|k| {
                self.runs.get(k).is_some_and(|r| {
                    run.is_none_or(|x| r.id == x)
                        && except.is_none_or(|x| r.id != x)
                        && (run.is_some() || !r.dry)
                })
            })
            .collect();
        if run.is_none()
            && let Some(e) = self.docs.get_mut(&(kind, id.to_owned()))
        {
            let dropped: Vec<Queued> = e.queue.drain(..).collect();
            self.queued_dropped(dropped);
        }
        let who = json!({ "by": by.by, "id": by.id });
        let note = match &by.id {
            Some(i) => format!("stopped by {} {i}", by.by.as_str()),
            None => format!("stopped by {}", by.by.as_str()),
        };
        for &k in &keys {
            if let Some(r) = self.runs.get_mut(&k) {
                r.trace.stopped_by = Some(who.clone());
            }
            self.end_run(home, now, k, "stopped", Some(note.clone()));
        }
        keys.len()
    }

    fn stop_runs_of(&mut self, home: &dyn Home, now: i64, kind: DocKind, id: &str, why: &str) {
        for k in self.runs_of(kind, id, true) {
            self.end_run(home, now, k, "stopped", Some(why.to_owned()));
        }
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            let dropped: Vec<Queued> = e.queue.drain(..).collect();
            self.queued_dropped(dropped);
        }
    }

    /// Ends a run without a home at hand (removing a document).
    fn end_run_quiet(&mut self, key: u64, result: &str, why: &str) {
        self.finish_run(key, self.last_now, result, Some(why.to_owned()));
    }

    fn end_run(&mut self, home: &dyn Home, now: i64, key: u64, result: &str, note: Option<String>) {
        let next = self.finish_run(key, now, result, note);
        // A run that waited in the queue starts now.
        if let Some((kind, id)) = next {
            self.start_queued(home, now, kind, &id);
        }
    }

    /// Ends a run; gives the document whose queue may start the next one.
    fn finish_run(
        &mut self,
        key: u64,
        now: i64,
        result: &str,
        note: Option<String>,
    ) -> Option<(DocKind, String)> {
        // The mark under the message that started it, when it was not told yet.
        if !self.runs.get(&key)?.dry {
            self.tell_mark(key);
        }
        let mut run = self.runs.remove(&key)?;
        self.run_ids.remove(&run.id);
        // A kept run that ends is kept no more: a power cut never brings it back.
        if run.kept {
            self.save_now();
        }
        for (fi, f) in run.fibers.iter().enumerate() {
            let w = f.wait.clone();
            self.disarm(key, fi as u16, &w);
        }
        self.ready.retain(|(k, _)| *k != key);
        for c in std::mem::take(&mut run.children) {
            if let Some(ck) = self.run_ids.get(&c).copied() {
                self.finish_run(ck, now, "stopped", Some("the run that started it ended".into()));
            }
        }
        // Paths still running stop with the run.
        for f in run.fibers.iter().filter(|f| !f.done) {
            if let Some(l) = &f.lane
                && let Some(x) = l
                    .trace
                    .and_then(|t| run.trace.steps.get_mut(t))
                    .and_then(|s| s.paths.get_mut(l.n as usize))
                && x.result.is_none()
            {
                x.result = Some("stopped".into());
                x.ended = Some(now);
            }
        }
        let open_result = if result == "error" { "error" } else { "stopped" };
        let mut noted = false;
        for s in run.trace.steps.iter_mut().filter(|s| s.ended.is_none()) {
            s.ended = Some(now);
            if s.result.is_none() {
                s.result = Some(open_result.into());
            }
            if let Some(n) = &note
                && !noted
            {
                s.note = Some(n.clone());
                noted = true;
            }
        }
        if let Some(n) = &note
            && !noted
        {
            match run.trace.steps.last_mut() {
                Some(last) if result == "error" || result == "stopped" => {
                    last.note = Some(match &last.note {
                        Some(old) => format!("{old}; {n}"),
                        None => n.clone(),
                    });
                }
                _ => {
                    run.trace.trigger.facts.insert("note".into(), json!(n));
                }
            }
        }
        if run.untraced > 0 {
            run.trace
                .trigger
                .facts
                .insert("steps_not_recorded".into(), json!(run.untraced));
        }
        run.trace.result = result.to_owned();
        run.trace.ended = Some(now);
        self.push_output(Output::RunEnded {
            kind: run.kind,
            id: run.doc_id.clone(),
            run: run.id.clone(),
            at: now,
            result: result.to_owned(),
        });
        let max = self.limits.traces;
        if let Some(e) = self.docs.get_mut(&(run.kind, run.doc_id.clone())) {
            if !run.dry {
                e.last_result = Some(result.to_owned());
            }
            e.traces.push_front(run.trace.clone());
            e.traces.truncate(max);
        }
        self.ended.push_back(Ended {
            id: run.id.clone(),
            lineage: run.lineage.clone(),
            behind: run.behind.clone(),
            mark: run.mark.clone(),
            took: std::mem::take(&mut run.took),
        });
        while self.ended.len() > self.limits.ended_runs {
            self.ended.pop_front();
        }
        if let Some((pid, pfi)) = &run.parent
            && let Some(pk) = self.run_ids.get(pid).copied()
        {
            self.child_ended(pk, *pfi, &run.id, result, now);
        }
        let queued = self
            .docs
            .get(&(run.kind, run.doc_id.clone()))
            .is_some_and(|e| !e.queue.is_empty());
        (queued && !run.dry).then(|| (run.kind, run.doc_id.clone()))
    }

    fn start_queued(&mut self, home: &dyn Home, now: i64, kind: DocKind, id: &str) {
        if !self.runs_of(kind, id, false).is_empty() || self.runs.len() >= self.limits.runs {
            return;
        }
        let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) else {
            return;
        };
        let Some(q) = e.queue.pop_front() else { return };
        let Some(doc) = e.doc.clone() else {
            self.queued_dropped([q]);
            return;
        };
        let carry = q.carry();
        self.create_run(
            home,
            now,
            kind,
            id,
            doc,
            q.run_id,
            q.facts,
            q.lineage,
            q.condition,
            false,
            q.args,
            q.parent,
            carry,
        );
    }

    fn child_ended(&mut self, pk: u64, pfi: u16, child: &str, result: &str, now: i64) {
        let Some(p) = self.runs.get_mut(&pk) else { return };
        p.children.retain(|c| c != child);
        let Some(f) = p.fibers.get_mut(pfi as usize) else {
            return;
        };
        let Wait::Routine {
            child: c,
            stop,
            trace,
        } = &f.wait
        else {
            return;
        };
        if c.as_deref().is_some_and(|c| c != child) {
            return;
        }
        let (stop, trace) = (*stop, *trace);
        let bad = result != "finished";
        if bad {
            p.problems = true;
        }
        self.trace_end(pk, trace, now, result, None);
        if bad && stop && matches!(result, "error" | "stopped") {
            // Ended in `pump`, where the home is at hand.
            if let Some(p) = self.runs.get_mut(&pk) {
                p.stop_after = Some(format!("the routine it ran ended: {result}"));
            }
        }
        self.resume(pk, pfi);
    }

    // --- running

    fn pump(&mut self, home: &dyn Home, now: i64) {
        self.last_now = self.last_now.max(now);
        let mut guard = 0u64;
        let cap = (self.limits.runs as u64 + 1) * (self.limits.steps_per_run as u64 + 1);
        while let Some((key, fi)) = self.ready.pop_front() {
            guard += 1;
            if guard > cap {
                break;
            }
            let stop = self.runs.get_mut(&key).and_then(|r| r.stop_after.take());
            if let Some(why) = stop {
                self.end_run(home, now, key, "error", Some(why));
                continue;
            }
            self.advance(home, now, key, fi);
        }
    }

    /// Makes a waiting fiber ready to go on with its next step.
    fn resume(&mut self, key: u64, fi: u16) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(f) = run.fibers.get_mut(fi as usize) else {
            return;
        };
        let w = std::mem::replace(&mut f.wait, Wait::Ready);
        if let Some(frame) = f.stack.last_mut() {
            frame.idx += 1;
        }
        // A kept run moves on from a wait for an answer, a delay or a
        // `wait_for`: kept again as it is now, so that a power cut brings it
        // back from here, never from the wait it left. Not after a command's
        // outcome, a routine or its message stored: a power cut brings it
        // back from its last copy, whose commands since go again.
        let kept = run.kept && leaves_kept(&w);
        self.disarm(key, fi, &w);
        self.ready.push_back((key, fi));
        if kept {
            self.save_now();
        }
    }

    fn trace_start(&mut self, key: u64, id: &str, now: i64) -> Option<usize> {
        let max = self.limits.trace_steps;
        let run = self.runs.get_mut(&key)?;
        if run.trace.steps.len() >= max {
            run.untraced += 1;
            return None;
        }
        run.trace.steps.push(TraceStep {
            id: id.to_owned(),
            started: now,
            ended: None,
            result: None,
            operation: None,
            note: None,
            paths: Vec::new(),
            conversation: None,
        });
        Some(run.trace.steps.len() - 1)
    }

    fn trace_end(&mut self, key: u64, t: Option<usize>, now: i64, result: &str, note: Option<String>) {
        let note = note.map(|n| self.redact(key, self.mask(key, n)));
        let Some(s) = t.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) else {
            return;
        };
        s.ended = Some(now);
        s.result = Some(result.to_owned());
        if let Some(n) = note {
            s.note = Some(match s.note.take() {
                Some(old) => format!("{old}; {n}"),
                None => n,
            });
        }
    }

    /// A note as a trace keeps it: no word a person wrote that the run holds.
    fn mask(&self, key: u64, note: String) -> String {
        match self.runs.get(&key) {
            Some(r) => chat::masked(note, &chat::run_words(r)),
            None => note,
        }
    }

    /// Records the conversation a `send_message` writes in on its step of
    /// the trace ([`TraceStep::conversation`]).
    fn trace_conversation(&mut self, key: u64, t: Option<usize>, conversation: &str) {
        if let Some(s) = t.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) {
            s.conversation = Some(conversation.to_owned());
        }
    }

    fn trace_note(&mut self, key: u64, t: Option<usize>, note: String) {
        let note = self.redact(key, self.mask(key, note));
        let Some(s) = t.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) else {
            return;
        };
        s.note = Some(match s.note.take() {
            Some(old) => format!("{old}; {note}"),
            None => note,
        });
    }

    fn mark_problem(&mut self, key: u64) {
        if let Some(r) = self.runs.get_mut(&key) {
            r.problems = true;
        }
    }

    fn advance(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        loop {
            let Some(run) = self.runs.get_mut(&key) else {
                return;
            };
            let Some(fiber) = run.fibers.get(fi as usize) else {
                return;
            };
            if fiber.done || !matches!(fiber.wait, Wait::Ready) {
                return;
            }
            let Some(frame) = fiber.stack.last() else {
                self.fiber_done(home, now, key, fi);
                return;
            };
            let doc = run.doc.clone();
            let path = frame.path.clone();
            let i = frame.idx;
            let Some(list) = resolve(&doc, &path) else {
                self.end_run(
                    home,
                    now,
                    key,
                    "error",
                    Some("the run lost its place in its steps".into()),
                );
                return;
            };
            if i >= list.len() {
                self.frame_done(home, now, key, fi);
                continue;
            }
            run.steps_run += 1;
            if run.steps_run > self.limits.steps_per_run {
                let why = format!("it ran more than {} steps", self.limits.steps_per_run);
                self.end_run(home, now, key, "error", Some(why));
                return;
            }
            let step = &list[i];
            if step.enabled == Some(false) {
                let t = self.trace_start(key, &step.id, now);
                self.trace_end(key, t, now, "skipped", Some("the step is turned off".into()));
                self.next_step(key, fi);
                continue;
            }
            match self.exec(home, now, key, fi, step, &path, i) {
                Flow::Next => self.next_step(key, fi),
                Flow::Pushed => {}
                Flow::Wait | Flow::Ended => return,
            }
        }
    }

    fn next_step(&mut self, key: u64, fi: u16) {
        if let Some(frame) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .and_then(|f| f.stack.last_mut())
        {
            frame.idx += 1;
        }
    }

    fn push_frame(&mut self, key: u64, fi: u16, path: Path, rep: Option<Rep>) {
        if let Some(f) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
        {
            f.stack.push(Frame { path, idx: 0, rep });
        }
    }

    /// A list of steps ended: a repeat goes round again, or the step that
    /// holds the list is done.
    fn frame_done(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        let Some(run) = self.runs.get(&key) else { return };
        let Some(frame) = run.fibers.get(fi as usize).and_then(|f| f.stack.last()) else {
            return;
        };
        if let Some(rep) = frame.rep.clone() {
            let doc = run.doc.clone();
            let path = frame.path.clone();
            let iter = rep.iter + 1;
            let step = path
                .split_last()
                .and_then(|((idx, _), parent)| resolve(&doc, parent).and_then(|l| l.get(*idx as usize)));
            let mut max_hit = rep.max_hit;
            let again = match step.map(|s| &s.what) {
                Some(Do::Repeat {
                    count,
                    while_,
                    until,
                    for_each,
                    ..
                }) => {
                    let room = iter < rep.limit;
                    let wants = if count.is_some() {
                        true
                    } else if let Some(w) = while_ {
                        self.eval_run_bool(home, now, key, w) == Some(true)
                    } else if let Some(u) = until {
                        self.eval_run_bool(home, now, key, u) != Some(true)
                    } else if for_each.is_some() {
                        rep.items
                            .as_ref()
                            .is_some_and(|items| (iter as usize) < items.len())
                    } else {
                        false
                    };
                    if wants && !room && count.is_none() {
                        max_hit = true;
                    }
                    wants && room
                }
                _ => false,
            };
            let late = again && rep.deadline.is_some_and(|d| now >= d);
            let again = again && !late;
            if again {
                if let Some(run) = self.runs.get_mut(&key)
                    && let Some(f) = run.fibers.get_mut(fi as usize)
                {
                    let item = rep
                        .items
                        .as_ref()
                        .and_then(|items| items.get(iter as usize).cloned());
                    if let (Some(var), Some(item)) = (&rep.var, item) {
                        run.vars.insert(var.clone(), item);
                    }
                    if let Some(frame) = f.stack.last_mut() {
                        frame.idx = 0;
                        if let Some(r) = &mut frame.rep {
                            r.iter = iter;
                        }
                    }
                }
                return;
            }
            let note = if late {
                format!("ran {iter} times, and stopped at its time limit")
            } else if max_hit {
                format!("ran {iter} times, and stopped at its most, {}", rep.limit)
            } else {
                format!("ran {iter} times")
            };
            self.trace_end(
                key,
                rep.trace,
                now,
                if late { "timed_out" } else { "done" },
                Some(note),
            );
            if late && rep.stop_late {
                let id = step.map(|s| s.id.clone()).unwrap_or_default();
                self.end_run(home, now, key, "stopped", Some(format!("{id} timed out")));
                return;
            }
        }
        match stop_after_own_steps(self.runs.get(&key), fi) {
            Some((wait, true, false)) => {
                self.end_run(home, now, key, "stopped", Some(format!("{wait} timed out")));
                return;
            }
            Some((cmd, true, true)) => {
                self.end_run(home, now, key, "error", Some(format!("{cmd} did not succeed")));
                return;
            }
            _ => {}
        }
        if let Some(f) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
        {
            f.stack.pop();
            if let Some(parent) = f.stack.last_mut() {
                parent.idx += 1;
            }
        }
    }

    /// A list of steps reached its end. A path counts towards its step;
    /// the run ends once every list of steps it started has ended.
    fn fiber_done(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(f) = run.fibers.get_mut(fi as usize) else {
            return;
        };
        f.done = true;
        f.stack.clear();
        let parent = f.parent;
        let lane = f.lane.clone();
        if let Some(l) = &lane {
            self.lane_ended(key, l, now, "done");
        }
        if let Some(p) = parent {
            self.path_done(home, now, key, p, lane.as_ref().map_or(0, |l| l.of));
        }
        let Some(run) = self.runs.get(&key) else {
            return;
        };
        if run.fibers.iter().all(|f| f.done) {
            let result = if run.problems {
                "finished_with_problems"
            } else {
                "finished"
            };
            self.end_run(home, now, key, result, None);
        }
    }

    /// A path of the `parallel` step that fiber `p` runs (its run `of`) is
    /// done. Once enough are, the run goes on: the paths still running are
    /// stopped, or go on in the background. A path done after that has
    /// finished in the background, and changes nothing here.
    fn path_done(&mut self, home: &dyn Home, now: i64, key: u64, p: u16, of: u32) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(pf) = run.fibers.get_mut(p as usize) else {
            return;
        };
        if pf.done {
            return;
        }
        let Wait::Children {
            remaining,
            trace,
            of: waits_for,
            stop,
        } = &mut pf.wait
        else {
            return;
        };
        if *waits_for != of {
            return;
        }
        *remaining = remaining.saturating_sub(1);
        if *remaining > 0 {
            return;
        }
        let (trace, stop) = (*trace, *stop);
        let running: Vec<u16> = run
            .fibers
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.done && f.parent == Some(p) && f.lane.as_ref().is_some_and(|l| l.of == of))
            .map(|(c, _)| c as u16)
            .collect();
        let mut note = None;
        if let Some(s) = trace.and_then(|t| run.trace.steps.get_mut(t)) {
            let done = s.paths.iter().filter(|x| x.result.is_some()).count();
            for x in s.paths.iter_mut() {
                x.at_continue = Some(
                    match (&x.result, stop) {
                        (Some(_), _) => "done",
                        (None, true) => "stopped",
                        (None, false) => "running",
                    }
                    .to_owned(),
                );
            }
            if !running.is_empty() {
                let n = s.paths.len();
                note = Some(format!("went on when {done} of its {n} paths were done"));
            }
        }
        if stop {
            for c in running {
                self.stop_fiber(home, now, key, c, "stopped: the run went on");
            }
        }
        self.trace_end(key, trace, now, "done", note);
        self.resume(key, p);
    }

    /// Stops a list of steps where it is, and everything it started: the
    /// step it is in ends `stopped`, a wait is abandoned, a routine it
    /// waits for is stopped. A command already sent is not undone.
    fn stop_fiber(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16, why: &str) {
        let Some(run) = self.runs.get(&key) else {
            return;
        };
        let started: Vec<u16> = run
            .fibers
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.done && f.parent == Some(fi))
            .map(|(c, _)| c as u16)
            .collect();
        for c in started {
            self.stop_fiber(home, now, key, c, why);
        }
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let run_id = run.id.clone();
        let Some(f) = run.fibers.get_mut(fi as usize) else {
            return;
        };
        if f.done {
            return;
        }
        let wait = std::mem::replace(&mut f.wait, Wait::Ready);
        let repeats: Vec<Option<usize>> = f
            .stack
            .iter()
            .filter_map(|fr| fr.rep.as_ref().map(|r| r.trace))
            .collect();
        f.done = true;
        f.stack.clear();
        let lane = f.lane.clone();
        self.disarm(key, fi, &wait);
        self.ready.retain(|x| *x != (key, fi));
        self.trace_end(key, wait.trace(), now, "stopped", Some(why.to_owned()));
        for t in repeats {
            self.trace_end(key, t, now, "stopped", None);
        }
        if let Some(l) = &lane {
            self.lane_ended(key, l, now, "stopped");
        }
        if let Wait::Routine { child, .. } = &wait {
            match child.as_ref().and_then(|c| self.run_ids.get(c).copied()) {
                Some(ck) => {
                    self.end_run(
                        home,
                        now,
                        ck,
                        "stopped",
                        Some("the path that ran it was stopped".into()),
                    );
                }
                None => {
                    let me = Some((run_id, fi));
                    for e in self.docs.values_mut() {
                        e.queue.retain(|q| q.parent != me);
                    }
                }
            }
        }
    }

    /// Records how a path ended, once.
    fn lane_ended(&mut self, key: u64, lane: &Lane, now: i64, result: &str) {
        let Some(x) = lane
            .trace
            .and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t))
            .and_then(|s| s.paths.get_mut(lane.n as usize))
        else {
            return;
        };
        if x.result.is_none() {
            x.result = Some(result.to_owned());
            x.ended = Some(now);
        }
    }

    fn set_wait(&mut self, key: u64, fi: u16, wait: Wait) {
        // A wait step's first wait sets the mark under the message that
        // started the run; a command's outcome does not.
        let waits = matches!(
            wait,
            Wait::Delay { .. } | Wait::Until { .. } | Wait::For { .. } | Wait::Answer { .. }
        );
        if waits {
            self.mark_at_wait(key);
        }
        if let Some(f) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
        {
            f.wait = wait;
        }
        self.rearm_run(key, fi);
    }

    fn is_dry(&self, key: u64) -> bool {
        self.runs.get(&key).is_some_and(|r| r.dry)
    }

    /// A step that failed: the run goes on with problems, or ends as an
    /// error with `on_failure: stop`.
    fn failed(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        t: Option<usize>,
        stop: bool,
        why: String,
    ) -> Flow {
        self.trace_end(key, t, now, "failed", Some(why.clone()));
        self.mark_problem(key);
        if stop {
            self.end_run(home, now, key, "error", Some(why));
            Flow::Ended
        } else {
            Flow::Next
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        step: &Step,
        path: &[(u16, Seg)],
        i: usize,
    ) -> Flow {
        let t = self.trace_start(key, &step.id, now);
        let stop_on_failure = step.on_failure == Some(OnFailure::Stop);
        let dry = self.is_dry(key);
        let pretended = if dry {
            self.runs
                .get(&key)
                .and_then(|r| r.pretend_steps.get(&step.id).cloned())
        } else {
            None
        };
        // A command or a question to an AI model that fails, pretended.
        let pretend_fail = match (&pretended, &step.what) {
            (Some(StepPretend::Failed), Do::Command { retry, failed, .. }) => {
                Some((retry.as_ref().map(|r| r.times), failed))
            }
            (
                Some(StepPretend::Failed),
                Do::AskAi { failed, .. } | Do::WebRequest { failed, .. } | Do::SendMessage { failed, .. },
            ) => Some((None, failed)),
            (Some(StepPretend::Failed), Do::Say { retry, failed, .. }) => {
                Some((retry.as_ref().map(|r| r.times), failed))
            }
            _ => None,
        };
        if let Some((times, failed)) = pretend_fail {
            let tries = times.map_or(String::new(), |n| format!(", after trying again {n} times"));
            self.trace_end(key, t, now, "failed", Some(format!("pretended: it fails{tries}")));
            self.mark_problem(key);
            if failed.as_ref().is_some_and(|e| !e.is_empty()) {
                let mut p = path.to_vec();
                p.push((i as u16, Seg::Failed));
                self.push_frame(key, fi, p, None);
                return Flow::Pushed;
            }
            if stop_on_failure {
                self.end_run(
                    home,
                    now,
                    key,
                    "error",
                    Some(format!("{} failed (pretended)", step.id)),
                );
                return Flow::Ended;
            }
            return Flow::Next;
        }
        // A wait that runs out of time, or that reminds, pretended.
        if let Some(p) = &pretended
            && let Do::WaitUntil {
                on_timeout,
                timed_out,
                reminder,
                ..
            }
            | Do::WaitFor {
                on_timeout,
                timed_out,
                reminder,
                ..
            } = &step.what
        {
            match p {
                StepPretend::TimedOut => {
                    self.trace_end(
                        key,
                        t,
                        now,
                        "timed_out",
                        Some("pretended: the time runs out".into()),
                    );
                    if timed_out.as_ref().is_some_and(|e| !e.is_empty()) {
                        let mut path = path.to_vec();
                        path.push((i as u16, Seg::TimedOut));
                        self.push_frame(key, fi, path, None);
                        return Flow::Pushed;
                    }
                    if *on_timeout == Some(OnTimeout::Stop) {
                        self.end_run(
                            home,
                            now,
                            key,
                            "stopped",
                            Some(format!("{} timed out (pretended)", step.id)),
                        );
                        return Flow::Ended;
                    }
                    return Flow::Next;
                }
                StepPretend::Reminded if reminder.is_some() => {
                    self.start_reminder(key, fi);
                    self.trace_end(
                        key,
                        t,
                        now,
                        "dry",
                        Some("pretended: it waits long enough to remind".into()),
                    );
                    return Flow::Next;
                }
                _ => {}
            }
        }
        match &step.what {
            Do::AskAi { .. } => self.ask_ai(home, now, key, fi, t, step, path, i),
            Do::WebRequest { .. } => self.web_request(home, now, key, fi, t, step, path, i),
            Do::SendMessage { .. } => self.send_message(home, now, key, fi, t, step, path, i),
            Do::Command {
                target,
                capability,
                command,
                args,
                wait_for_outcome,
                timeout,
                ..
            } => {
                let again = self
                    .runs
                    .get_mut(&key)
                    .and_then(|r| r.fibers.get_mut(fi as usize))
                    .map(|f| std::mem::take(&mut f.again))
                    .unwrap_or_default();
                let fired = self
                    .runs
                    .get(&key)
                    .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
                let parts = match resolve_parts(
                    home,
                    target,
                    fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str())),
                    capability,
                ) {
                    Ok(p) => p,
                    Err(why) => return self.failed(home, now, key, t, stop_on_failure, why),
                };
                let had = !parts.is_empty();
                let mut parts = crate::eval::taking(home, target, capability, command, parts);
                let repeated = |d: &str, p: &str| again.iter().find(|a| a.device == d && a.part == p);
                if !again.is_empty() {
                    parts.retain(|(d, p)| repeated(d, p).is_some());
                }
                if parts.is_empty() {
                    let what = match target {
                        Target::Group { place, kind, .. } if had => {
                            format!("no {kind} in {place} can {command}")
                        }
                        Target::Group { place, kind, .. } => format!("no {kind} in {place} has {capability}"),
                        _ => format!("no part has {capability}"),
                    };
                    self.trace_end(key, t, now, "no_parts", Some(what));
                    return Flow::Next;
                }
                // Every text a command takes reaches others (rules.md,
                // "Levels"): a message to a chat or a topic, away from the
                // home too; a list's item, a printer's page, a helper's
                // text where the household sees it; a speaker's words in
                // the room; an event's title, place, notes and tags in the
                // calendar it is written to.
                let sends = |name: &str| check::calendar::sends_text(capability, command, name);
                let texts_out = args.as_ref().is_some_and(|a| a.keys().any(|k| sends(k)));
                if texts_out {
                    self.begin_sink(key);
                }
                let (mut data, words) =
                    match self.eval_args_words(home, now, Some(key), capability, command, args.as_ref()) {
                        Ok(d) => d,
                        Err(why) => return self.failed(home, now, key, t, stop_on_failure, why),
                    };
                if texts_out {
                    let texts: Vec<&str> = data
                        .iter()
                        .filter(|(k, _)| sends(k))
                        .filter_map(|(_, d)| match d {
                            Data::Text(t) => Some(t.as_str()),
                            _ => None,
                        })
                        .collect();
                    let targets: Vec<String> = parts.iter().map(|(d, _)| d.clone()).collect();
                    let sink = if capability == check::calendar::CALENDAR {
                        calendar::Sink::Calendars(&targets)
                    } else if capability == "speech" {
                        calendar::Sink::Speaker
                    } else {
                        calendar::Sink::Away
                    };
                    if let Some(why) = self.calendar_sink(home, key, &texts, sink) {
                        return self.failed(home, now, key, t, stop_on_failure, why);
                    }
                }
                // A rule's write to a calendar: its saver may change it, its
                // account allows writing, and the rule has writes left.
                if capability == check::calendar::CALENDAR
                    && check::calendar::WRITES.contains(&command.as_str())
                {
                    let devices: Vec<String> = parts.iter().map(|(d, _)| d.clone()).collect();
                    if let Err(why) = self.calendar_write(home, now, key, &devices) {
                        return self.failed(home, now, key, t, stop_on_failure, why);
                    }
                    if command == "remove_event" && data.contains_key("event") {
                        data.entry("title".into())
                            .or_insert_with(|| Data::Text(String::new()));
                    }
                }
                let cmds = parts
                    .into_iter()
                    .map(|(device, part)| Cmd {
                        command: repeated(&device, &part).map_or(command, |a| &a.command).clone(),
                        device,
                        part,
                        capability: capability.clone(),
                        args: data.clone(),
                        words: words.clone(),
                    })
                    .collect();
                let timeout_ms = timeout
                    .as_ref()
                    .and_then(doc::Dur::ms)
                    .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS)
                    .clamp(0, MAX_COMMAND_TIMEOUT_MS);
                let group = !matches!(target, Target::Part { .. } | Target::Trigger { .. });
                self.send(
                    home,
                    now,
                    key,
                    fi,
                    t,
                    cmds,
                    wait_for_outcome.unwrap_or(true),
                    timeout_ms,
                    stop_on_failure,
                    group,
                )
            }
            Do::Delay { dur } => {
                let (v, _, missing) = self.eval_run(home, now, key, dur, false);
                let Some(Val::Duration(ms)) = v else {
                    let why = format!("the delay has no duration: {}", missing.join("; "));
                    return self.failed(home, now, key, t, stop_on_failure, why);
                };
                let ms = ms.clamp(0, MAX_WAIT_MS);
                if dry {
                    let note = format!("would wait {}", crate::value::duration_words(ms));
                    self.trace_end(key, t, now, "dry", Some(note));
                    return Flow::Next;
                }
                if ms == 0 {
                    self.trace_end(key, t, now, "done", None);
                    return Flow::Next;
                }
                self.set_wait(
                    key,
                    fi,
                    Wait::Delay {
                        until: now + ms,
                        trace: t,
                    },
                );
                Flow::Wait
            }
            Do::WaitUntil {
                expr,
                hold,
                timeout,
                on_timeout,
                reminder,
                ..
            } => {
                let hold = hold
                    .as_ref()
                    .and_then(doc::Dur::ms)
                    .unwrap_or(0)
                    .clamp(0, MAX_WAIT_MS);
                let timeout = timeout.ms().unwrap_or(0).clamp(0, MAX_WAIT_MS);
                let (v, boundary, _) = self.eval_run(home, now, key, expr, true);
                let holds = v == Some(Val::Bool(true));
                if dry {
                    let note = format!(
                        "would wait until the condition holds{}; it {} now",
                        if hold > 0 { " for a while" } else { "" },
                        if holds { "holds" } else { "does not hold" }
                    );
                    self.trace_end(key, t, now, "dry", Some(note));
                    return Flow::Next;
                }
                if holds && hold == 0 {
                    self.trace_end(key, t, now, "held", None);
                    return Flow::Next;
                }
                self.subscribe(key, fi, expr_keys(expr));
                self.set_wait(
                    key,
                    fi,
                    Wait::Until {
                        timeout_at: now + timeout,
                        stop: *on_timeout == Some(OnTimeout::Stop),
                        hold,
                        held_since: holds.then_some(now),
                        boundary,
                        trace: t,
                        remind_at: remind_at(reminder.as_ref(), now),
                    },
                );
                Flow::Wait
            }
            Do::WaitFor {
                trigger,
                timeout,
                on_timeout,
                reminder,
                ..
            } => {
                if dry {
                    self.trace_end(key, t, now, "dry", Some("would wait for its trigger".into()));
                    return Flow::Next;
                }
                let timeout = timeout.ms().unwrap_or(0).clamp(0, MAX_WAIT_MS);
                let next_at = self.next_trigger_time(home, now, &trigger.what);
                let (last, boundary) = match &trigger.what {
                    When::BecomesTrue { expr, .. } => {
                        let (v, b, _) = self.eval_run(home, now, key, expr, true);
                        (
                            match v {
                                Some(Val::Bool(x)) => Some(x),
                                _ => None,
                            },
                            b,
                        )
                    }
                    _ => (None, None),
                };
                self.subscribe(key, fi, trigger_keys(&trigger.what));
                self.set_wait(
                    key,
                    fi,
                    Wait::For {
                        timeout_at: now + timeout,
                        stop: *on_timeout == Some(OnTimeout::Stop),
                        last,
                        pending: None,
                        next_at,
                        boundary,
                        trace: t,
                        remind_at: remind_at(reminder.as_ref(), now),
                    },
                );
                Flow::Wait
            }
            Do::If { branches, otherwise } => {
                for (b, br) in branches.iter().enumerate() {
                    if self.eval_run_bool(home, now, key, &br.when) == Some(true) {
                        self.trace_end(key, t, now, &format!("branch_{}", b + 1), None);
                        let mut p = path.to_vec();
                        p.push((i as u16, Seg::Branch(b as u8)));
                        self.push_frame(key, fi, p, None);
                        return Flow::Pushed;
                    }
                }
                if otherwise.is_some() {
                    self.trace_end(key, t, now, "else", None);
                    let mut p = path.to_vec();
                    p.push((i as u16, Seg::Else));
                    self.push_frame(key, fi, p, None);
                    return Flow::Pushed;
                }
                self.trace_end(key, t, now, "no_branch", None);
                Flow::Next
            }
            Do::Repeat {
                count,
                while_,
                until: _,
                for_each,
                max,
                timeout,
                on_timeout,
                ..
            } => {
                let max = max.unwrap_or(1000).min(1000);
                let mut limit = max;
                let mut items = None;
                let mut var = None;
                let first = if let Some(c) = count {
                    match self.eval_run(home, now, key, c, false).0 {
                        Some(Val::Num(n, _)) => {
                            let n = n.floor().max(0.0).min(u32::MAX as f64) as u32;
                            limit = n.min(max);
                            limit > 0
                        }
                        _ => {
                            let why = "the count has no value".to_owned();
                            return self.failed(home, now, key, t, stop_on_failure, why);
                        }
                    }
                } else if let Some(w) = while_ {
                    self.eval_run_bool(home, now, key, w) == Some(true)
                } else if let Some(fe) = for_each {
                    match self.eval_run(home, now, key, &fe.items, false).0 {
                        Some(Val::List(list)) => {
                            let go = !list.is_empty();
                            if let (Some(run), Some(first)) = (self.runs.get_mut(&key), list.first()) {
                                run.vars.insert(fe.var.clone(), first.clone());
                            }
                            var = Some(fe.var.clone());
                            items = Some(list);
                            go
                        }
                        _ => {
                            let why = "the list has no value".to_owned();
                            return self.failed(home, now, key, t, stop_on_failure, why);
                        }
                    }
                } else {
                    true
                };
                if !first {
                    self.trace_end(key, t, now, "done", Some("ran 0 times".into()));
                    return Flow::Next;
                }
                let mut p = path.to_vec();
                p.push((i as u16, Seg::Body));
                let rep = Rep {
                    iter: 0,
                    limit,
                    max_hit: false,
                    deadline: timeout
                        .as_ref()
                        .and_then(doc::Dur::ms)
                        .map(|ms| now + ms.clamp(0, MAX_WAIT_MS)),
                    stop_late: *on_timeout == Some(OnTimeout::Stop),
                    items,
                    var,
                    trace: t,
                };
                self.push_frame(key, fi, p, Some(rep));
                Flow::Pushed
            }
            Do::Parallel {
                branches,
                continue_after,
                others,
            } => {
                let n = branches.len();
                let need = continue_after.map_or(n, |c| (c as usize).clamp(1, n));
                let race = *others == Some(Others::Stop) && need < n;
                let Some(run) = self.runs.get_mut(&key) else {
                    return Flow::Ended;
                };
                let live = run.fibers.iter().filter(|f| !f.done).count();
                if live + n > self.limits.branches_per_run {
                    let why = format!(
                        "more than {} lists of steps would run side by side",
                        self.limits.branches_per_run
                    );
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let of = run.steps_run;
                if let Some(s) = t.and_then(|t| run.trace.steps.get_mut(t)) {
                    s.paths = vec![TracePath::default(); n];
                }
                let mut new = Vec::new();
                for b in 0..n {
                    let mut p = path.to_vec();
                    p.push((i as u16, Seg::Par(b as u8)));
                    let fiber = Fiber {
                        stack: vec![Frame {
                            path: p,
                            idx: 0,
                            rep: None,
                        }],
                        wait: Wait::Ready,
                        parent: Some(fi),
                        done: false,
                        attempt: 0,
                        again: Vec::new(),
                        lane: Some(Lane {
                            of,
                            n: b as u8,
                            trace: t,
                        }),
                    };
                    // A slot of a list that ended, unless paths it started still run.
                    let free = (0..run.fibers.len()).find(|&s| {
                        run.fibers[s].done
                            && !run.fibers.iter().any(|c| !c.done && c.parent == Some(s as u16))
                    });
                    let slot = match free {
                        Some(s) => {
                            run.fibers[s] = fiber;
                            s
                        }
                        None => {
                            run.fibers.push(fiber);
                            run.fibers.len() - 1
                        }
                    };
                    new.push(slot as u16);
                }
                if let Some(f) = run.fibers.get_mut(fi as usize) {
                    f.wait = Wait::Children {
                        remaining: need as u16,
                        trace: t,
                        of,
                        stop: race && !dry,
                    };
                }
                for s in new {
                    self.ready.push_back((key, s));
                }
                if race && dry {
                    let note = "a dry run waits for nothing, so it cannot tell which path would be done first: it stopped none";
                    self.trace_note(key, t, note.to_owned());
                }
                Flow::Wait
            }
            Do::Set { variable, value } => {
                let (v, _, missing) = self.eval_run(home, now, key, value, false);
                let note = match &v {
                    Some(x) => format!("{variable} = {}", to_json(x)),
                    None => format!("{variable} has no value: {}", missing.join("; ")),
                };
                if let Some(run) = self.runs.get_mut(&key) {
                    match v {
                        Some(x) => {
                            run.vars.insert(variable.clone(), x);
                        }
                        None => {
                            run.vars.remove(variable);
                        }
                    }
                }
                self.trace_end(key, t, now, "done", Some(note));
                // Another path of this run may be waiting on the variable.
                self.wake_on_var(home, now, key, fi, variable);
                Flow::Next
            }
            Do::RunRoutine { routine, args, wait } => {
                let Some((doc, ok)) = self
                    .docs
                    .get(&(DocKind::Routine, routine.clone()))
                    .and_then(|e| e.doc.clone().map(|d| (d, !crate::breaks(&e.problems))))
                else {
                    let why = format!("there is no routine {routine}");
                    return self.failed(home, now, key, t, stop_on_failure, why);
                };
                if !ok {
                    let why = format!("the routine {routine} has problems and does not run");
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let mut vals = BTreeMap::new();
                for (k, e) in args.iter().flatten() {
                    match self.eval_run(home, now, key, e, false) {
                        (Some(v), _, _) => {
                            vals.insert(k.clone(), v);
                        }
                        (None, _, missing) => {
                            let why = format!("{k} has no value: {}", missing.join("; "));
                            return self.failed(home, now, key, t, stop_on_failure, why);
                        }
                    }
                }
                let wait = wait.unwrap_or(true);
                let Some(run) = self.runs.get(&key) else {
                    return Flow::Ended;
                };
                let lineage = run.lineage.clone();
                let mut extra = Map::new();
                extra.insert("by".into(), json!(run.kind));
                extra.insert("by_id".into(), json!(run.doc_id));
                extra.insert("parent".into(), json!(run.id));
                // A routine that a run started by an arrival runs keeps it,
                // and so does one that a run a person started runs.
                for k in ["arrival", BY_HAND] {
                    if let Some(a) = run.facts.extra.get(k) {
                        extra.insert(k.into(), a.clone());
                    }
                }
                let facts = Facts {
                    at: now,
                    extra,
                    ..Facts::default()
                };
                // The person behind the run goes with it, named as they were,
                // and so does the mark under the message that started it.
                let carry = Carry {
                    behind: run.behind.clone(),
                    resolved: true,
                    mark: run.mark.clone().map(|mut m| {
                        m.root = Some(m.root.unwrap_or_else(|| run.id.clone()));
                        m
                    }),
                    message: None,
                };
                if lineage.len() >= self.limits.chain {
                    let why = format!(
                        "a chain of {} rules and routines is the most there may be",
                        lineage.len()
                    );
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                if wait {
                    // Waiting first, so that a run that ends at once finds it.
                    if let Some(f) = self
                        .runs
                        .get_mut(&key)
                        .and_then(|r| r.fibers.get_mut(fi as usize))
                    {
                        f.wait = Wait::Routine {
                            child: None,
                            stop: stop_on_failure,
                            trace: t,
                        };
                    }
                }
                let parent = wait.then_some((key, fi));
                let started = self.start_doc_run(
                    home,
                    now,
                    DocKind::Routine,
                    routine,
                    doc,
                    facts,
                    lineage,
                    None,
                    dry,
                    vals,
                    parent,
                    carry,
                );
                match started {
                    Start::Started(run_id) | Start::Queued(run_id) => {
                        self.trace_note(key, t, format!("run {run_id}"));
                        if wait {
                            // The child may have ended already (it ran no waiting step).
                            let still = self
                                .runs
                                .get(&key)
                                .and_then(|r| r.fibers.get(fi as usize))
                                .is_some_and(|f| matches!(f.wait, Wait::Routine { .. }));
                            if still { Flow::Wait } else { Flow::Pushed }
                        } else {
                            self.trace_end(key, t, now, "started", None);
                            Flow::Next
                        }
                    }
                    Start::Ignored(run_id) => {
                        if let Some(f) = self
                            .runs
                            .get_mut(&key)
                            .and_then(|r| r.fibers.get_mut(fi as usize))
                        {
                            f.wait = Wait::Ready;
                        }
                        self.trace_end(key, t, now, "ignored", Some(format!("see run {run_id}")));
                        Flow::Next
                    }
                }
            }
            Do::ApplyScene { scene, transition } => self.exec_scene(
                home,
                now,
                key,
                fi,
                t,
                scene,
                transition.as_deref(),
                stop_on_failure,
            ),
            Do::Notify {
                to,
                title,
                message,
                importance,
                actions,
                wait,
                answer_into,
                picture,
            } => {
                let people = recipients(home, to);
                self.begin_sink(key);
                let title = title.as_ref().map(|p| self.render_noted(home, now, key, p));
                let (message, noted) = self.render_noted(home, now, key, message);
                // Its title or message holds words where they differ from
                // how a note writes them.
                let words = message != noted || title.as_ref().is_some_and(|(t, n)| t != n);
                let title = title.map(|(t, _)| t);
                let texts: Vec<&str> = title
                    .iter()
                    .map(String::as_str)
                    .chain([message.as_str()])
                    .collect();
                if let Some(why) = self.calendar_sink(home, key, &texts, calendar::Sink::People(&people)) {
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let acts: Vec<NotifyAction> = actions
                    .iter()
                    .flatten()
                    .map(|a| match a {
                        ActionDef::Answer { label, answer } => NotifyAction {
                            id: answer.clone(),
                            label: label.clone(),
                            link: None,
                        },
                        ActionDef::Routine { label, routine } => NotifyAction {
                            id: format!("routine.{routine}"),
                            label: label.clone(),
                            link: None,
                        },
                    })
                    .collect();
                let dry = dry || self.replay;
                if let (true, Some(StepPretend::Answer(a))) = (dry, &pretended) {
                    if let Some(run) = self.runs.get_mut(&key)
                        && let Some(v) = answer_into
                    {
                        let val = if run_var_is_text(&run.doc, v) {
                            Val::Text(a.clone())
                        } else {
                            Val::Opt(a.clone())
                        };
                        run.vars.insert(v.clone(), val);
                    }
                    self.trace_end(key, t, now, "answered", Some(format!("pretended: answered {a}")));
                    return Flow::Next;
                }
                if dry || people.is_empty() {
                    if let (Some(v), Some(run)) = (answer_into, self.runs.get_mut(&key)) {
                        run.vars.remove(v);
                    }
                    if dry {
                        let note = format!("would tell {}: {noted}", people.join(", "));
                        self.trace_end(key, t, now, "dry", Some(note));
                    } else {
                        self.trace_end(key, t, now, "nobody", Some("no one to tell".into()));
                    }
                    return Flow::Next;
                }
                let id = ids::new("n_");
                let Some(cause) = self.runs.get(&key).map(Run::cause) else {
                    return Flow::Ended;
                };
                // The camera now; one that cannot be found leaves the
                // notification without a picture, and the trace says why.
                let fired = self
                    .runs
                    .get(&key)
                    .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
                let camera = picture.as_ref().map(|t| {
                    let f = fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str()));
                    resolve_parts(home, t, f, check::CAMERA)
                        .and_then(|v| v.into_iter().next().ok_or_else(|| "no camera".to_owned()))
                });
                let ignores_quiet_hours = self.runs.get(&key).is_some_and(|r| self.ignores_quiet_hours(r));
                let sent = self.push_output(Output::Notify {
                    id: id.clone(),
                    to: people,
                    title,
                    message,
                    importance: importance.unwrap_or(doc::Importance::Normal).as_str().into(),
                    actions: acts.clone(),
                    cause,
                    picture: camera.clone().and_then(Result::ok),
                    ignores_quiet_hours,
                    words,
                    waits: wait.is_some(),
                });
                if !sent {
                    let why = "too many outputs were waiting for the core".to_owned();
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let routines: Vec<(String, String)> = acts
                    .iter()
                    .filter(|a| a.id.starts_with("routine."))
                    .map(|a| (a.id.clone(), a.id.trim_start_matches("routine.").to_owned()))
                    .collect();
                if !routines.is_empty() {
                    self.buttons.push_back((id.clone(), routines));
                    while self.buttons.len() > self.limits.notifications {
                        self.buttons.pop_front();
                    }
                }
                self.trace_note(key, t, format!("notification {id}"));
                match camera {
                    Some(Ok((d, p))) => self.trace_note(key, t, format!("with a picture from {d} {p}")),
                    Some(Err(why)) => self.trace_note(key, t, format!("without a picture: {why}")),
                    None => {}
                }
                match wait.as_ref().and_then(doc::Dur::ms) {
                    Some(w) => {
                        self.answers.insert(id.clone(), (key, fi));
                        self.set_wait(
                            key,
                            fi,
                            Wait::Answer {
                                notification: id,
                                until: now + w.clamp(0, MAX_WAIT_MS),
                                var: answer_into.clone(),
                                trace: t,
                            },
                        );
                        // Kept when the wait starts, so that a power cut keeps it.
                        self.keep_now(key);
                        Flow::Wait
                    }
                    None => {
                        self.trace_end(key, t, now, "sent", None);
                        Flow::Next
                    }
                }
            }
            Do::Say {
                text,
                voice,
                voice_name,
                on,
                volume,
                ..
            } => {
                let fired = self
                    .runs
                    .get(&key)
                    .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
                let f = fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str()));
                let speaker = match resolve_parts(home, voice, f, check::SPEECH)
                    .and_then(|v| v.into_iter().next().ok_or_else(|| "no voice".to_owned()))
                {
                    Ok(v) => v,
                    Err(why) => return self.failed(home, now, key, t, stop_on_failure, why),
                };
                // Every player once, in the order named; one that does not
                // play addresses is left out, and the trace says so.
                let mut players: Vec<(String, String)> = Vec::new();
                let mut left_out = Vec::new();
                for target in on {
                    let parts = match resolve_parts(home, target, f, check::PLAYBACK) {
                        Ok(p) => p,
                        Err(why) => return self.failed(home, now, key, t, stop_on_failure, why),
                    };
                    for (d, p) in parts {
                        let plays = home.device(&d).is_some_and(|x| {
                            x.part(&p)
                                .and_then(|x| x.capability(check::PLAYBACK))
                                .is_some_and(|c| c.features.iter().any(|x| x == check::PLAY_URL))
                        });
                        if !plays {
                            left_out.push(part_name(home, &d, &p));
                        } else if !players.contains(&(d.clone(), p.clone())) {
                            players.push((d, p));
                        }
                    }
                }
                if !left_out.is_empty() {
                    self.trace_note(
                        key,
                        t,
                        format!("left out, as they do not play addresses: {}", left_out.join(", ")),
                    );
                }
                if players.is_empty() {
                    self.trace_end(
                        key,
                        t,
                        now,
                        "no_parts",
                        Some("no player that plays addresses".into()),
                    );
                    return Flow::Next;
                }
                self.begin_sink(key);
                let (said, said_noted) = self.render_noted(home, now, key, text);
                let words = said != said_noted;
                let mut said = said.trim().to_owned();
                let said_noted = said_noted.trim().to_owned();
                if let Some(why) = self.calendar_sink(home, key, &[said.as_str()], calendar::Sink::Speaker) {
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                if said.is_empty() {
                    let why = "there is nothing to say: the text is empty".to_owned();
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let length = said.chars().count();
                if length > doc::MAX_SAY_TEXT {
                    said = said.chars().take(doc::MAX_SAY_TEXT).collect();
                    self.trace_note(
                        key,
                        t,
                        format!(
                            "the text was cut from {length} to {} characters",
                            doc::MAX_SAY_TEXT
                        ),
                    );
                }
                let names: Vec<String> = players.iter().map(|(d, p)| part_name(home, d, p)).collect();
                let shown = if said_noted == said {
                    said.clone()
                } else {
                    said_noted.chars().take(doc::MAX_SAY_TEXT).collect()
                };
                let how = format!(
                    "“{shown}” in {}{} on {}{}",
                    part_name(home, &speaker.0, &speaker.1),
                    voice_name
                        .as_ref()
                        .map(|v| format!("'s voice {v}"))
                        .unwrap_or_default(),
                    names.join(", "),
                    volume.map(|v| format!(" at {v} %")).unwrap_or_default()
                );
                if dry || self.replay {
                    self.trace_end(key, t, now, "dry", Some(format!("would say {how}")));
                    return Flow::Next;
                }
                if self.outputs.len() >= self.limits.outputs {
                    let why = "too many outputs were waiting for the core".to_owned();
                    return self.failed(home, now, key, t, stop_on_failure, why);
                }
                let Some((cause, person)) = self.runs.get(&key).map(|r| (r.cause(), r.behind.clone())) else {
                    return Flow::Ended;
                };
                self.trace_note(key, t, format!("saying {how}"));
                let clip_op = ids::new("op_");
                let mut ops = vec![OpState {
                    op: clip_op.clone(),
                    device: speaker.0.clone(),
                    part: speaker.1.clone(),
                    capability: check::SPEECH.into(),
                    command: "speak".into(),
                    outcome: None,
                    evidence: None,
                    quiet_hours: None,
                    answer: None,
                    repeat: None,
                }];
                let mut playing = Vec::new();
                for (d, p) in players {
                    let op = ids::new("op_");
                    playing.push((op.clone(), d.clone(), p.clone()));
                    ops.push(OpState {
                        op,
                        device: d,
                        part: p,
                        capability: check::PLAYBACK.into(),
                        command: check::PLAY_URL.into(),
                        outcome: None,
                        evidence: None,
                        quiet_hours: None,
                        answer: None,
                        repeat: None,
                    });
                }
                self.outputs.push(Output::Say {
                    clip_op,
                    voice: speaker,
                    text: said,
                    voice_name: voice_name.clone(),
                    players: playing,
                    volume: *volume,
                    cause,
                    person,
                    words,
                });
                self.wait_outcomes(
                    key,
                    fi,
                    t,
                    ops,
                    now,
                    SAY_LIMIT_MS + OUTCOME_GRACE_MS,
                    stop_on_failure,
                );
                Flow::Wait
            }
            Do::Presence { person, set } => {
                let people: Vec<String> = if person == doc::EVERYONE_HOME {
                    home.person_ids()
                        .into_iter()
                        .filter_map(|id| home.person(&id))
                        .filter(|p| p.tracked && p.role == Role::Resident && p.home == Some(true))
                        .map(|p| p.id)
                        .collect()
                } else {
                    vec![person.clone()]
                };
                let mut off = Vec::new();
                let mut todo = Vec::new();
                for id in people {
                    match home.person(&id) {
                        Some(p) if !p.tracked => off.push(p.name),
                        Some(p) => {
                            let same = match set {
                                PresenceSet::Home => p.home == Some(true),
                                PresenceSet::Away => p.home == Some(false),
                                PresenceSet::Asleep => p.home == Some(true) && p.asleep,
                                PresenceSet::Awake => !p.asleep,
                            };
                            if !same {
                                todo.push(p.id);
                            }
                        }
                        None => off.push(id),
                    }
                }
                let note = (!off.is_empty()).then(|| format!("not followed: {}", off.join(", ")));
                let (dry, cause) = match self.runs.get(&key) {
                    Some(r) => (r.dry || self.replay, r.cause()),
                    None => return Flow::Ended,
                };
                let result = if todo.is_empty() {
                    if off.is_empty() {
                        "unchanged"
                    } else {
                        "presence_off"
                    }
                } else if dry {
                    "dry"
                } else {
                    "done"
                };
                if !todo.is_empty() && !dry {
                    self.outputs.push(Output::Presence {
                        people: todo,
                        set: *set,
                        cause,
                    });
                }
                self.trace_end(key, t, now, result, note);
                Flow::Next
            }
            Do::SetHomeMode { mode } => {
                let (dry, cause, pretend) = match self.runs.get(&key) {
                    Some(r) => (r.dry || self.replay, r.cause(), r.pretend.clone()),
                    None => return Flow::Ended,
                };
                // As the run sees it: a dry run may pretend the mode.
                let h = PretendHome {
                    home,
                    values: &pretend,
                    now,
                }
                .household();
                let result = if h.on_holiday {
                    "on_holiday"
                } else if h.home_mode == *mode {
                    "unchanged"
                } else if dry {
                    "dry"
                } else {
                    "done"
                };
                if result == "done" {
                    self.outputs.push(Output::SetHomeMode { mode: *mode, cause });
                }
                self.trace_end(key, t, now, result, None);
                Flow::Next
            }
            Do::SwitchRule { rule, on } => {
                let (dry, cause) = match self.runs.get(&key) {
                    Some(r) => (r.dry || self.replay, r.cause()),
                    None => return Flow::Ended,
                };
                let now_on = self
                    .docs
                    .get(&(DocKind::Rule, rule.clone()))
                    .and_then(|e| e.doc.clone())
                    .map(|d| match d.as_ref() {
                        Document::Rule(r) => (r.enabled, r.archived),
                        _ => (false, false),
                    });
                let result = match now_on {
                    None => "not_found",
                    // An archived rule stays off.
                    Some((_, true)) if *on => "archived",
                    Some((was, _)) if was == *on => "unchanged",
                    Some(_) if dry => "dry",
                    Some(_) => "done",
                };
                if result == "done" {
                    self.outputs.push(Output::SwitchRule {
                        rule: rule.clone(),
                        on: *on,
                        cause,
                    });
                }
                self.trace_end(key, t, now, result, None);
                Flow::Next
            }
            Do::StopRuns { rule, routine } => {
                let (dry, cause, me) = match self.runs.get(&key) {
                    Some(r) => (r.dry || self.replay, r.cause(), r.id.clone()),
                    None => return Flow::Ended,
                };
                let (kind, id) = match (rule, routine) {
                    (Some(r), _) => (DocKind::Rule, r.clone()),
                    (_, Some(r)) => (DocKind::Routine, r.clone()),
                    _ => return Flow::Next,
                };
                let others = self
                    .runs_of(kind, &id, false)
                    .into_iter()
                    .filter(|k| *k != key)
                    .count();
                let waiting = self.docs.get(&(kind, id.clone())).map(|e| e.queue.len());
                let result = match waiting {
                    None => "not_found",
                    Some(q) if others + q == 0 => "none_running",
                    Some(_) if dry => "dry",
                    Some(_) => "stopped",
                };
                let note = match result {
                    "stopped" | "dry" => Some(format!(
                        "{} run(s) of {} {id}{}",
                        others,
                        kind.as_str(),
                        match waiting {
                            Some(q) if q > 0 => format!(" and {q} waiting"),
                            _ => String::new(),
                        }
                    )),
                    _ => None,
                };
                self.trace_end(key, t, now, result, note);
                if result == "stopped" {
                    self.stop_some(home, now, kind, &id, None, &cause, Some(&me));
                    // It may have stopped the run that started this one, and this one with it.
                    if !self.runs.contains_key(&key) {
                        return Flow::Ended;
                    }
                }
                Flow::Next
            }
            Do::Stop { reason, error } => {
                let result = if *error == Some(true) { "error" } else { "stopped" };
                self.trace_end(key, t, now, result, reason.clone());
                self.end_run(home, now, key, result, None);
                Flow::Ended
            }
            Do::Snapshot {
                targets,
                capabilities,
                into,
            } => {
                let fired = self
                    .runs
                    .get(&key)
                    .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
                let mut items = Vec::new();
                let mut protected = 0;
                for target in targets {
                    for c in capabilities {
                        if NEVER_RESTORED.contains(&c.as_str()) {
                            continue;
                        }
                        let fired = fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str()));
                        let Ok(parts) = resolve_parts(home, target, fired, c) else {
                            continue;
                        };
                        for (d, p) in parts {
                            // A garage door or a gate is not put back either.
                            if check::part_is_protected(home, &d, &p) {
                                protected += 1;
                                continue;
                            }
                            for r in RESTORABLE.iter().filter(|r| r.0 == c) {
                                let Some(cur) = home.value(&d, &p, c, r.1) else {
                                    continue;
                                };
                                if matches!(cur.quality, Quality::Unknown | Quality::Unavailable)
                                    || cur.data.is_null()
                                {
                                    continue;
                                }
                                if items.len() < SNAPSHOT_ITEMS {
                                    items.push(crate::value::Snap {
                                        device: d.clone(),
                                        part: p.clone(),
                                        capability: c.clone(),
                                        value: r.1.to_owned(),
                                        data: cur.data,
                                    });
                                }
                            }
                        }
                    }
                }
                let mut note = format!("kept {} settings in {into}", items.len());
                if protected > 0 {
                    note.push_str(&format!("; {protected} of a protected kind are not kept"));
                }
                if let Some(run) = self.runs.get_mut(&key) {
                    run.vars.insert(into.clone(), Val::Snapshot(items));
                }
                self.trace_end(key, t, now, "done", Some(note));
                Flow::Next
            }
            Do::Restore { from, transition } => {
                let items = match self.runs.get(&key).and_then(|r| r.vars.get(from)) {
                    Some(Val::Snapshot(items)) => items.clone(),
                    _ => {
                        let why = format!("nothing was kept in {from}");
                        return self.failed(home, now, key, t, stop_on_failure, why);
                    }
                };
                let transition = transition.as_ref().and_then(doc::Dur::ms);
                let cmds = restore_commands(home, &items, transition);
                if cmds.is_empty() {
                    self.trace_end(key, t, now, "done", Some("nothing to put back".into()));
                    return Flow::Next;
                }
                self.send(
                    home,
                    now,
                    key,
                    fi,
                    t,
                    cmds,
                    true,
                    DEFAULT_COMMAND_TIMEOUT_MS,
                    stop_on_failure,
                    true,
                )
            }
        }
    }

    /// The text written out, and as a note writes it: with the placeholder
    /// in the place of a person's words.
    fn render_noted(&mut self, home: &dyn Home, now: i64, key: u64, parts: &[TextPart]) -> (String, String) {
        let tz = home.time_zone();
        let mut out = String::new();
        let mut noted = String::new();
        for p in parts {
            match p {
                TextPart::Text { text } => {
                    out.push_str(text);
                    noted.push_str(text);
                }
                TextPart::Expr { expr } => match self.eval_run(home, now, key, expr, false).0 {
                    Some(v) => {
                        out.push_str(&display(&v, home, &tz, now));
                        noted.push_str(&crate::value::noted(&v, home, &tz, now));
                    }
                    None => {
                        out.push('?');
                        noted.push('?');
                    }
                },
            }
        }
        (out, noted)
    }

    fn eval_args(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: Option<u64>,
        capability: &str,
        command: &str,
        args: Option<&BTreeMap<String, Expr>>,
    ) -> Result<BTreeMap<String, Data>, String> {
        self.eval_args_words(home, now, key, capability, command, args)
            .map(|(a, _)| a)
    }

    /// The arguments, and which of them hold a person's words.
    #[allow(clippy::type_complexity)]
    fn eval_args_words(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: Option<u64>,
        capability: &str,
        command: &str,
        args: Option<&BTreeMap<String, Expr>>,
    ) -> Result<(BTreeMap<String, Data>, Vec<String>), String> {
        let def = Catalogue::get()
            .capability(capability)
            .and_then(|c| c.command(command));
        let mut out = BTreeMap::new();
        let mut words = Vec::new();
        for (name, e) in args.into_iter().flatten() {
            let (v, _, missing) = match key {
                Some(k) => self.eval_run(home, now, k, e, false),
                None => self.eval_free(home, now, e, None, false),
            };
            let Some(mut v) = v else {
                return Err(format!("{name} has no value: {}", missing.join("; ")));
            };
            let a = def.and_then(|d| d.args.iter().find(|a| a.id == *name));
            // Lists travel to a calendar as text: ids and words separated by commas.
            if capability == check::calendar::CALENDAR
                && let Val::List(items) = &v
            {
                let texts: Vec<String> = items
                    .iter()
                    .filter_map(|i| match i {
                        Val::Text(t) | Val::Person(t) | Val::Opt(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect();
                v = Val::Text(texts.join(","));
            }
            let Some(data) = to_data(&v, a.map(|a| a.kind), a.and_then(|a| a.unit.as_deref())) else {
                return Err(format!("{name} cannot be sent"));
            };
            if v.has_words() {
                words.push(name.clone());
            }
            out.insert(name.clone(), data);
        }
        Ok((out, words))
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_scene(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        scene: &str,
        transition: Option<&str>,
        stop_on_failure: bool,
    ) -> Flow {
        let Some(doc) = self
            .docs
            .get(&(DocKind::Scene, scene.to_owned()))
            .and_then(|e| e.doc.clone())
        else {
            let why = format!("there is no scene {scene}");
            return self.failed(home, now, key, t, stop_on_failure, why);
        };
        let Document::Scene(s) = doc.as_ref() else {
            return Flow::Next;
        };
        let mut cmds = Vec::new();
        let mut problems = Vec::new();
        for setting in &s.settings {
            let parts = match resolve_parts(home, &setting.target, None, &setting.capability) {
                Ok(p) => crate::eval::taking(home, &setting.target, &setting.capability, &setting.command, p),
                Err(why) => {
                    problems.push(why);
                    continue;
                }
            };
            let args = match self.eval_args(
                home,
                now,
                Some(key),
                &setting.capability,
                &setting.command,
                setting.args.as_ref(),
            ) {
                Ok(a) => a,
                Err(why) => {
                    problems.push(why);
                    continue;
                }
            };
            for (d, p) in parts {
                let mut a = args.clone();
                if let Some(tr) = transition
                    && supports_transition(home, &d, &p, &setting.capability, &setting.command)
                {
                    a.entry("transition".into())
                        .or_insert_with(|| Data::Text(tr.to_owned()));
                }
                cmds.push(Cmd {
                    device: d,
                    part: p,
                    capability: setting.capability.clone(),
                    command: setting.command.clone(),
                    args: a,
                    words: Vec::new(),
                });
            }
        }
        if !problems.is_empty() {
            self.mark_problem(key);
            self.trace_note(key, t, problems.join("; "));
        }
        if cmds.is_empty() {
            let result = if problems.is_empty() { "no_parts" } else { "failed" };
            self.trace_end(key, t, now, result, None);
            if stop_on_failure && !problems.is_empty() {
                self.end_run(
                    home,
                    now,
                    key,
                    "error",
                    Some("the scene could not be applied".into()),
                );
                return Flow::Ended;
            }
            return Flow::Next;
        }
        self.send(
            home,
            now,
            key,
            fi,
            t,
            cmds,
            true,
            DEFAULT_COMMAND_TIMEOUT_MS,
            stop_on_failure,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        cmds: Vec<Cmd>,
        wait: bool,
        timeout_ms: i64,
        stop: bool,
        group: bool,
    ) -> Flow {
        let Some(run) = self.runs.get(&key) else {
            return Flow::Ended;
        };
        if run.dry || self.replay {
            let lines: Vec<String> = cmds
                .iter()
                .map(|c| {
                    // A person's words as the placeholder.
                    let mut args = c.args.clone();
                    for w in &c.words {
                        if let Some(Data::Text(s)) = args.get_mut(w) {
                            *s = crate::value::placeholder(s.chars().count());
                        }
                    }
                    format!(
                        "would send {}.{}({}) to {} {}",
                        c.capability,
                        c.command,
                        args_text(&args),
                        c.device,
                        c.part
                    )
                })
                .collect();
            self.trace_end(key, t, now, "dry", Some(lines.join("; ")));
            return Flow::Next;
        }
        if self.outputs.len() + cmds.len() > self.limits.outputs {
            let why = "too many outputs were waiting for the core".to_owned();
            return self.failed(home, now, key, t, stop, why);
        }
        let cause = run.cause();
        let ignores_quiet_hours = self.ignores_quiet_hours(run);
        let by_hand = run.facts.extra.contains_key(BY_HAND);
        let person = run.behind.clone();
        let arrival = run
            .facts
            .extra
            .get("arrival")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut deadline = now + timeout_ms + OUTCOME_GRACE_MS;
        let mut ops = Vec::new();
        for c in cmds {
            let op = ids::new("op_");
            let repeat = meant(home, &c);
            let confirm = arrival.clone().filter(|_| {
                let kind = home.device(&c.device).map(|d| {
                    d.part(&c.part)
                        .and_then(|p| p.kind.clone())
                        .unwrap_or_else(|| d.kind.clone())
                });
                let position = c.args.get("position").and_then(Data::as_f64);
                crate::check::opens_door(kind.as_deref(), &c.capability, &c.command, position)
            });
            if confirm.is_some() {
                deadline = deadline.max(now + CONFIRM_MS + timeout_ms + OUTCOME_GRACE_MS);
            }
            self.outputs.push(Output::Command {
                confirm,
                op: op.clone(),
                device: c.device.clone(),
                part: c.part.clone(),
                capability: c.capability.clone(),
                command: c.command.clone(),
                args: c.args,
                timeout_ms: timeout_ms.max(0) as u64,
                cause: cause.clone(),
                ignores_quiet_hours,
                by_hand,
                person: person.clone(),
                words: c.words,
            });
            ops.push(OpState {
                op,
                device: c.device,
                part: c.part,
                capability: c.capability,
                command: c.command,
                outcome: None,
                evidence: None,
                quiet_hours: None,
                answer: None,
                repeat,
            });
        }
        let op_id = if group || ops.len() != 1 {
            ids::new("op_")
        } else {
            ops[0].op.clone()
        };
        if !wait {
            let op = operation_json(&op_id, group, &ops, now, None, None);
            if let Some(s) = t.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) {
                s.operation = Some(op);
            }
            self.trace_end(key, t, now, "sent", Some("not waiting for the outcome".into()));
            return Flow::Next;
        }
        for o in &ops {
            self.ops.insert(o.op.clone(), (key, fi));
        }
        let attempt = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .map_or(0, |f| std::mem::take(&mut f.attempt));
        self.set_wait(
            key,
            fi,
            Wait::Outcome {
                ops,
                started: now,
                deadline,
                stop,
                group,
                op_id,
                trace: t,
                attempt,
            },
        );
        Flow::Wait
    }

    /// Waits for the outcomes of operations the core carries out for one
    /// step as a group (a `say`), at most `limit_ms`.
    #[allow(clippy::too_many_arguments)]
    fn wait_outcomes(
        &mut self,
        key: u64,
        fi: u16,
        t: Option<usize>,
        ops: Vec<OpState>,
        now: i64,
        limit_ms: i64,
        stop: bool,
    ) {
        for o in &ops {
            self.ops.insert(o.op.clone(), (key, fi));
        }
        let attempt = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .map_or(0, |f| std::mem::take(&mut f.attempt));
        let op = operation_json(&ids::new("op_"), true, &ops, now, None, None);
        if let Some(s) = t.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) {
            s.operation = Some(op.clone());
        }
        self.set_wait(
            key,
            fi,
            Wait::Outcome {
                ops,
                started: now,
                deadline: now + limit_ms,
                stop,
                group: true,
                op_id: op["id"].as_str().unwrap_or_default().to_owned(),
                trace: t,
                attempt,
            },
        );
    }

    /// Every outcome is in, or the time is up.
    fn finish_outcome(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        let Some(f) = self
            .runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
        else {
            return;
        };
        let w = std::mem::replace(&mut f.wait, Wait::Ready);
        let Wait::Outcome {
            mut ops,
            started,
            stop,
            group,
            op_id,
            trace,
            attempt,
            ..
        } = w.clone()
        else {
            f.wait = w;
            return;
        };
        f.wait = w;
        let mut worst = Outcome::Confirmed;
        for o in &mut ops {
            if o.outcome.is_none() {
                o.outcome = Some(Outcome::Unknown);
                o.evidence = Some("no outcome came in time".into());
            }
            worst = worse(worst, o.outcome.unwrap_or(Outcome::Unknown));
        }
        // An AI model's answer goes into the step's variable; without one the step failed.
        if let Some(into) = ask_ai::asked_into(self.runs.get(&key), fi) {
            worst = self.take_answer(home, now, key, fi, trace, &mut ops, worst, &into);
        } else if let Some(into) = web_request::requested_into(self.runs.get(&key), fi) {
            worst = self.take_web_answer(home, now, key, fi, trace, &mut ops, worst, into.as_deref());
        }
        let op = operation_json(&op_id, group, &ops, started, Some(now), Some(worst));
        if let Some(s) = trace.and_then(|t| self.runs.get_mut(&key)?.trace.steps.get_mut(t)) {
            s.operation = Some(op);
        }
        let bad = matches!(worst, Outcome::Failed | Outcome::Unknown);
        let note = bad.then(|| {
            let failing: Vec<String> = ops
                .iter()
                .filter(|o| matches!(o.outcome, Some(Outcome::Failed | Outcome::Unknown)))
                .map(|o| {
                    format!(
                        "{} {}: {}{}",
                        o.device,
                        o.part,
                        o.outcome.map_or("unknown", |x| x.as_str()),
                        o.evidence
                            .as_deref()
                            .map(|e| format!(" ({e})"))
                            .unwrap_or_default()
                    )
                })
                .collect();
            failing.join("; ")
        });
        self.trace_end(key, trace, now, worst.as_str(), note.clone());
        if bad {
            self.mark_problem(key);
            // A `say` is said again to all its speakers.
            let commands = self
                .runs
                .get(&key)
                .and_then(|r| r.top(fi))
                .is_some_and(|(st, _)| matches!(st.what, Do::Command { .. }));
            let (retry, failed) = self
                .runs
                .get(&key)
                .and_then(|r| r.top(fi))
                .and_then(|(st, frame)| {
                    let lane = |failed: &Option<Vec<Step>>| {
                        failed.as_ref().filter(|e| !e.is_empty()).map(|_| {
                            let mut p = frame.path.clone();
                            p.push((frame.idx as u16, Seg::Failed));
                            p
                        })
                    };
                    match &st.what {
                        Do::Command { retry, failed, .. } | Do::Say { retry, failed, .. } => {
                            Some((retry.clone(), lane(failed)))
                        }
                        // Each question costs: it is never asked again by itself.
                        Do::AskAi { failed, .. } => Some((None, lane(failed))),
                        // A request may not be safe to send twice.
                        Do::WebRequest { failed, .. } => Some((None, lane(failed))),
                        _ => None,
                    }
                })
                .unwrap_or((None, None));
            if let Some(r) = retry.filter(|r| attempt < r.times) {
                let gap = r.gap.ms().unwrap_or(0).clamp(0, check::MAX_RETRY_GAP_MS);
                let words = crate::value::duration_words(gap);
                self.trace_note(
                    key,
                    trace,
                    format!("trying again in {words}, try {} of {}", attempt + 2, r.times + 1),
                );
                if commands
                    && let Some(f) = self
                        .runs
                        .get_mut(&key)
                        .and_then(|r| r.fibers.get_mut(fi as usize))
                {
                    f.again = ops
                        .into_iter()
                        .filter(|o| matches!(o.outcome, Some(Outcome::Failed | Outcome::Unknown)))
                        .map(|o| Again {
                            device: o.device,
                            part: o.part,
                            command: o.repeat.unwrap_or(o.command),
                        })
                        .collect();
                }
                self.set_wait(
                    key,
                    fi,
                    Wait::Retry {
                        until: now + gap,
                        attempt: attempt + 1,
                        trace,
                    },
                );
                return;
            }
            if let Some(p) = failed {
                if let Some(f) = self
                    .runs
                    .get_mut(&key)
                    .and_then(|r| r.fibers.get_mut(fi as usize))
                {
                    let w = std::mem::replace(&mut f.wait, Wait::Ready);
                    self.disarm(key, fi, &w);
                }
                self.push_frame(key, fi, p, None);
                self.ready.push_back((key, fi));
                return;
            }
            if stop {
                self.end_run(
                    home,
                    now,
                    key,
                    "error",
                    Some(format!("a command did not succeed: {}", note.unwrap_or_default())),
                );
                return;
            }
        }
        self.resume(key, fi);
    }

    fn wake_trigger(&mut self, home: &dyn Home, now: i64, rule: &str, i: u8) {
        let Some((doc, ti)) = self.rule_trigger(rule, i) else {
            return;
        };
        let Document::Rule(r) = doc.as_ref() else { return };
        let t = &r.when[ti];
        if let When::Calendar(c) = &t.what {
            self.cal_wake(home, now, rule, i, &t.id, c);
            return;
        }
        let Some(state) = self.trig_state(rule, i).cloned() else {
            return;
        };
        if let When::BestHours {
            device,
            hours,
            in_a_row,
            ..
        } = &t.what
        {
            let row = in_a_row.unwrap_or(false);
            let facts_of = |start: i64, end: i64, value: Option<Val>| {
                let mut extra = Map::new();
                extra.insert("starts".into(), json!(format_rfc3339(start)));
                extra.insert("ends".into(), json!(format_rfc3339(end)));
                extra.insert("hours".into(), json!(hours));
                Facts {
                    id: Some(t.id.clone()),
                    at: now,
                    value,
                    device: Some(device.clone()),
                    device_name: home.device(device).map(|d| d.name),
                    extra,
                    ..Facts::default()
                }
            };
            // An hour left out, one at a time, counts as fired from when it
            // was left out; at its time it is a firing left out, traced.
            if !row {
                for (start, end) in self.skips.hours_of(rule, ti) {
                    if start > now || now - start > next::SKIP_WITHIN_MS || state.best_fired.contains(&start)
                    {
                        continue;
                    }
                    if let Some(s) = self.trig_state(rule, i) {
                        s.best_fired.push(start);
                    }
                    let f = next::Firing {
                        trigger: ti,
                        moment: start,
                        best: Some((false, end)),
                    };
                    let facts = facts_of(start, start + HOUR, None);
                    if !self.skip_firing(home, now, rule, &f, &facts) {
                        self.fire(home, now, rule, i, facts, None);
                    }
                }
            }
            let fired = self.best_counted(rule, ti, row);
            if state.next_at.is_some_and(|a| a <= now)
                && let Some(p) = self.best_plan(home, now, &t.what, &fired)
                && p.start <= now
            {
                if let Some(s) = self.trig_state(rule, i) {
                    s.best_fired.push(p.start);
                }
                let facts = facts_of(p.start, p.end, Some(Val::Num(p.mean, p.unit)));
                let f = next::Firing {
                    trigger: ti,
                    moment: p.start,
                    best: Some((row, p.period_end)),
                };
                if !self.skip_firing(home, now, rule, &f, &facts) {
                    self.fire(home, now, rule, i, facts, None);
                }
            }
            self.best_rearm(home, now, rule, i);
            return;
        }
        // A group's parts whose `for` has lasted, each firing on its own while
        // its value is still what it changed to.
        if let When::ValueChanges {
            value: ValueRef::Group {
                capability, value, ..
            },
            ..
        } = &t.what
        {
            let due: Vec<(String, Pending)> = state
                .parts
                .iter()
                .filter(|(_, p)| p.at <= now)
                .map(|(k, p)| (k.clone(), p.clone()))
                .collect();
            for (k, p) in due {
                if let Some(s) = self.trig_state(rule, i) {
                    s.parts.remove(&k);
                }
                let (Some(device), Some(part)) = (p.facts.device.as_deref(), p.facts.part.as_deref()) else {
                    continue;
                };
                let still = home.value(device, part, capability, value).is_some_and(|c| {
                    let (kind, unit) = value_def(capability, value);
                    !matches!(c.quality, Quality::Unknown | Quality::Unavailable)
                        && match (&p.facts.value, from_data(&c.data, kind, unit)) {
                            (Some(a), Some(b)) => equal(a, &b) == Some(true),
                            _ => false,
                        }
                });
                if still {
                    let mut facts = p.facts.clone();
                    facts
                        .extra
                        .insert("since".into(), json!(format_rfc3339(facts.at)));
                    facts.at = now;
                    self.fire_pending(home, now, rule, i, facts, &p);
                }
            }
        }
        // A `for` that has lasted.
        if let Some(p) = state.pending.as_ref().filter(|p| p.at <= now) {
            let p = p.clone();
            if let Some(s) = self.trig_state(rule, i) {
                s.pending = None;
            }
            let still = match &t.what {
                When::ValueChanges {
                    value:
                        ValueRef::Ref {
                            device,
                            part,
                            capability,
                            value,
                        },
                    ..
                } => home.value(device, part, capability, value).is_some_and(|c| {
                    let (kind, unit) = value_def(capability, value);
                    !matches!(c.quality, Quality::Unknown | Quality::Unavailable)
                        && match (&p.facts.value, from_data(&c.data, kind, unit)) {
                            (Some(a), Some(b)) => equal(a, &b) == Some(true),
                            _ => false,
                        }
                }),
                _ => true,
            };
            if still {
                let mut facts = p.facts.clone();
                facts
                    .extra
                    .insert("since".into(), json!(format_rfc3339(facts.at)));
                facts.at = now;
                self.fire_pending(home, now, rule, i, facts, &p);
            }
        }
        // A time or the sun.
        if let Some(at) = state.next_at.filter(|a| *a <= now) {
            let next = self.next_trigger_time(home, now, &t.what);
            if let Some(s) = self.trig_state(rule, i) {
                s.next_at = next;
            }
            let mut extra = Map::new();
            match &t.what {
                When::Time {
                    at: doc::TimeAt::Fixed(time),
                    ..
                } => {
                    extra.insert("time".into(), json!(time));
                }
                When::Time {
                    at: doc::TimeAt::Value(v),
                    ..
                } => {
                    let c = home.time_zone().civil(at);
                    extra.insert("time".into(), json!(format!("{:02}:{:02}", c.hour, c.minute)));
                    extra.insert("from".into(), json!(v));
                }
                When::Sun { event, offset } => {
                    extra.insert("sun".into(), json!(event));
                    if let Some(o) = offset {
                        extra.insert("offset".into(), json!(o));
                    }
                }
                _ => {}
            }
            let facts = Facts {
                id: Some(t.id.clone()),
                at,
                extra,
                ..Facts::default()
            };
            let f = next::Firing {
                trigger: ti,
                moment: at,
                best: None,
            };
            if !self.skip_firing(home, now, rule, &f, &facts) {
                self.fire(home, now, rule, i, facts, None);
            }
        }
        if state.boundary.is_some_and(|b| b <= now) {
            if let Some(s) = self.trig_state(rule, i) {
                s.boundary = None;
            }
            self.reeval_trigger(home, now, rule, i, None);
        }
        self.rearm_trig(rule, i);
    }

    /// A `becomes_true` trigger, after a value it reads changed or a
    /// moment it compares with came.
    fn reeval_trigger(&mut self, home: &dyn Home, now: i64, rule: &str, i: u8, cause: Option<&Cause>) {
        let Some((doc, ti)) = self.rule_trigger(rule, i) else {
            return;
        };
        let Document::Rule(r) = doc.as_ref() else { return };
        let t = &r.when[ti];
        let When::BecomesTrue { expr, hold } = &t.what else {
            return;
        };
        let reader = self.reader_of(DocKind::Rule, rule);
        let (v, boundary, _) = self.eval_free_as(home, now, expr, None, true, Some(&reader));
        let result = match v {
            Some(Val::Bool(b)) => Some(b),
            _ => None,
        };
        let behind = self.person_of_cause(cause);
        let Some(state) = self.trig_state(rule, i) else {
            return;
        };
        let before = state.last;
        state.boundary = boundary;
        let mut fire = None;
        match result {
            Some(true) => {
                if before == Some(false) {
                    let facts = Facts {
                        id: Some(t.id.clone()),
                        at: now,
                        ..Facts::default()
                    };
                    match hold.as_ref().and_then(doc::Dur::ms) {
                        Some(h) if h > 0 => {
                            state.pending = Some(Pending {
                                at: now + h,
                                facts,
                                cause: cause.cloned(),
                                behind,
                            });
                        }
                        _ => fire = Some(facts),
                    }
                }
                state.last = Some(true);
            }
            Some(false) => {
                state.pending = None;
                state.last = Some(false);
            }
            None => state.pending = None,
        }
        self.rearm_trig(rule, i);
        if let Some(facts) = fire {
            self.fire(home, now, rule, i, facts, cause.cloned());
        }
    }

    /// The trigger a fiber waits for in a `wait_for` step.
    fn waiting_trigger(&self, key: u64, fi: u16) -> Option<Trigger> {
        let run = self.runs.get(&key)?;
        if !matches!(run.fibers.get(fi as usize)?.wait, Wait::For { .. }) {
            return None;
        }
        match &run.top(fi)?.0.what {
            Do::WaitFor { trigger, .. } => Some(trigger.as_ref().clone()),
            _ => None,
        }
    }

    fn wait_for_done(&mut self, _home: &dyn Home, now: i64, key: u64, fi: u16, facts: Facts) {
        let trace = self
            .runs
            .get(&key)
            .and_then(|r| r.fibers.get(fi as usize))
            .and_then(|f| f.wait.trace());
        let note = Value::Object(facts.to_json()).to_string();
        self.trace_end(key, trace, now, "triggered", Some(note));
        self.resume(key, fi);
    }

    #[allow(clippy::too_many_arguments)]
    fn run_value(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        v: (&str, &str, &str, &str),
        old: Option<&Data>,
        new: &Data,
    ) {
        let (device, part, capability, value) = v;
        let Some(t) = self.waiting_trigger(key, fi) else {
            // A `wait_until`, or a `wait_for` of `becomes_true`.
            self.reeval_run(home, now, key, fi);
            return;
        };
        match &t.what {
            When::ValueChanges { hold, .. } => {
                let change = self.value_change(
                    home,
                    now,
                    &t,
                    Some(key),
                    device,
                    part,
                    capability,
                    value,
                    old,
                    new,
                );
                let hold = hold.as_ref().and_then(doc::Dur::ms).unwrap_or(0);
                match change {
                    Change::Same => {}
                    Change::Cancel => {
                        if let Some(Wait::For { pending, .. }) = self.wait_mut(key, fi) {
                            *pending = None;
                        }
                        self.rearm_run(key, fi);
                    }
                    Change::Fire(facts) => {
                        if hold > 0 {
                            if let Some(Wait::For { pending, .. }) = self.wait_mut(key, fi) {
                                *pending = Some(Box::new((now + hold, *facts)));
                            }
                            self.rearm_run(key, fi);
                        } else {
                            self.wait_for_done(home, now, key, fi, *facts);
                        }
                    }
                }
            }
            _ => self.reeval_run(home, now, key, fi),
        }
    }

    fn wait_mut(&mut self, key: u64, fi: u16) -> Option<&mut Wait> {
        self.runs
            .get_mut(&key)
            .and_then(|r| r.fibers.get_mut(fi as usize))
            .map(|f| &mut f.wait)
    }

    /// The other paths of a run that wait until a condition on `var` holds
    /// look again when a path sets it, as they do when a device value they
    /// read changes; otherwise they would only go on when their limit ran out.
    fn wake_on_var(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16, var: &str) {
        let Some(run) = self.runs.get(&key) else { return };
        let waiting: Vec<u16> = (0..run.fibers.len() as u16)
            .filter(|&j| j != fi)
            .filter(|&j| {
                run.fibers
                    .get(j as usize)
                    .is_some_and(|f| !f.done && matches!(f.wait, Wait::Until { .. } | Wait::For { .. }))
            })
            .filter(|&j| {
                run.top(j).is_some_and(|(step, _)| match &step.what {
                    Do::WaitUntil { expr, .. } => reads_var(expr, var),
                    Do::WaitFor { trigger, .. } => {
                        matches!(&trigger.what, When::BecomesTrue { expr, .. } if reads_var(expr, var))
                    }
                    _ => false,
                })
            })
            .collect();
        for j in waiting {
            self.reeval_run(home, now, key, j);
        }
    }

    /// A `wait_until`, or a `wait_for` of `becomes_true`, after a value it
    /// reads changed or a moment it compares with came.
    fn reeval_run(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        let Some(run) = self.runs.get(&key) else { return };
        let Some(frame) = run.fibers.get(fi as usize).and_then(|f| f.stack.last()) else {
            return;
        };
        let (doc, path, idx) = (run.doc.clone(), frame.path.clone(), frame.idx);
        let waiting = run.fibers.get(fi as usize).map(|f| f.wait.clone());
        let Some(step) = resolve(&doc, &path).and_then(|l| l.get(idx)) else {
            return;
        };
        match (&step.what, waiting.as_ref()) {
            (Do::WaitUntil { expr, .. }, Some(Wait::Until { .. })) => {
                let (v, boundary, _) = self.eval_run(home, now, key, expr, true);
                let holds = v == Some(Val::Bool(true));
                let mut done = false;
                if let Some(Wait::Until {
                    hold,
                    held_since,
                    boundary: b,
                    ..
                }) = self.wait_mut(key, fi)
                {
                    *b = boundary;
                    if holds {
                        if held_since.is_none() {
                            *held_since = Some(now);
                        }
                        done = *hold == 0;
                    } else {
                        *held_since = None;
                    }
                }
                if done {
                    let trace = self.wait_mut(key, fi).and_then(|w| w.trace());
                    self.trace_end(key, trace, now, "held", None);
                    self.resume(key, fi);
                } else {
                    self.rearm_run(key, fi);
                }
            }
            (Do::WaitFor { trigger, .. }, Some(Wait::For { .. })) => {
                let When::BecomesTrue { expr, hold } = &trigger.what else {
                    return;
                };
                let (v, boundary, _) = self.eval_run(home, now, key, expr, true);
                let result = match v {
                    Some(Val::Bool(b)) => Some(b),
                    _ => None,
                };
                let hold = hold.as_ref().and_then(doc::Dur::ms).unwrap_or(0);
                let facts = Facts {
                    id: Some(trigger.id.clone()),
                    at: now,
                    ..Facts::default()
                };
                let mut fire = None;
                if let Some(Wait::For {
                    last,
                    pending,
                    boundary: b,
                    ..
                }) = self.wait_mut(key, fi)
                {
                    *b = boundary;
                    match result {
                        Some(true) => {
                            if *last == Some(false) {
                                if hold > 0 {
                                    *pending = Some(Box::new((now + hold, facts)));
                                } else {
                                    fire = Some(facts);
                                }
                            }
                            *last = Some(true);
                        }
                        Some(false) => {
                            *pending = None;
                            *last = Some(false);
                        }
                        None => *pending = None,
                    }
                }
                match fire {
                    Some(f) => self.wait_for_done(home, now, key, fi, f),
                    None => self.rearm_run(key, fi),
                }
            }
            _ => {}
        }
    }

    fn wake_run(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16) {
        let Some(w) = self
            .runs
            .get(&key)
            .and_then(|r| r.fibers.get(fi as usize))
            .map(|f| f.wait.clone())
        else {
            return;
        };
        let step_id = self
            .runs
            .get(&key)
            .and_then(|r| r.top(fi))
            .map(|(s, _)| s.id.clone())
            .unwrap_or_default();
        if let Wait::Until {
            remind_at: Some(r),
            trace,
            ..
        }
        | Wait::For {
            remind_at: Some(r),
            trace,
            ..
        } = &w
            && *r <= now
        {
            if let Some(Wait::Until { remind_at, .. } | Wait::For { remind_at, .. }) = self.wait_mut(key, fi)
            {
                *remind_at = None;
            }
            self.trace_note(key, *trace, "reminded".into());
            self.start_reminder(key, fi);
        }
        match w {
            Wait::Delay { until, trace } if until <= now => {
                self.trace_end(key, trace, now, "done", None);
                self.resume(key, fi);
            }
            Wait::Until {
                timeout_at,
                stop,
                hold,
                held_since,
                boundary,
                trace,
                ..
            } => {
                let held_at = held_since.map(|s| s + hold);
                if held_at.is_some_and(|h| h <= now && h <= timeout_at) {
                    self.trace_end(key, trace, now, "held", None);
                    self.resume(key, fi);
                } else if timeout_at <= now {
                    self.timed_out(home, now, key, fi, trace, stop, &step_id);
                } else if boundary.is_some_and(|b| b <= now) {
                    self.reeval_run(home, now, key, fi);
                } else {
                    self.rearm_run(key, fi);
                }
            }
            Wait::For {
                timeout_at,
                stop,
                pending,
                next_at,
                boundary,
                trace,
                ..
            } => {
                if let Some(p) = pending.filter(|p| p.0 <= now) {
                    let (at, facts) = *p;
                    let still = self
                        .waiting_trigger(key, fi)
                        .is_none_or(|t| still_holds(home, &t.what, &facts));
                    if let Some(Wait::For { pending, .. }) = self.wait_mut(key, fi) {
                        *pending = None;
                    }
                    if still && at <= timeout_at {
                        self.wait_for_done(home, now, key, fi, facts);
                        return;
                    }
                }
                if let Some(at) = next_at.filter(|a| *a <= now && *a <= timeout_at) {
                    let id = self.waiting_trigger(key, fi).map(|t| t.id).unwrap_or_default();
                    let facts = Facts {
                        id: Some(id),
                        at,
                        ..Facts::default()
                    };
                    self.wait_for_done(home, now, key, fi, facts);
                } else if timeout_at <= now {
                    self.timed_out(home, now, key, fi, trace, stop, &step_id);
                } else if boundary.is_some_and(|b| b <= now) {
                    self.reeval_run(home, now, key, fi);
                } else {
                    self.rearm_run(key, fi);
                }
            }
            Wait::Outcome { deadline, .. } if deadline <= now => self.finish_outcome(home, now, key, fi),
            Wait::Retry { until, attempt, .. } if until <= now => {
                if let Some(f) = self
                    .runs
                    .get_mut(&key)
                    .and_then(|r| r.fibers.get_mut(fi as usize))
                {
                    let w = std::mem::replace(&mut f.wait, Wait::Ready);
                    f.attempt = attempt;
                    self.disarm(key, fi, &w);
                }
                self.ready.push_back((key, fi));
            }
            Wait::Answer {
                until, var, trace, ..
            } if until <= now => {
                if let (Some(v), Some(run)) = (var, self.runs.get_mut(&key)) {
                    run.vars.remove(&v);
                }
                self.trace_end(key, trace, now, "no_answer", None);
                self.resume(key, fi);
            }
            Wait::Message {
                until, stored: false, ..
            } if until <= now => {
                let why = "failed: chat did not say in time that it stored the message";
                self.message_failed_waiting(home, now, key, fi, why);
            }
            Wait::Message {
                until,
                stored: true,
                trace,
                ..
            } if until <= now => {
                self.clear_answer_vars(key, fi);
                self.trace_end(key, trace, now, "no_answer", None);
                self.resume(key, fi);
            }
            _ => self.rearm_run(key, fi),
        }
    }

    /// The reminder of the wait fiber `fi` is in: its steps run as a list of
    /// their own beside the wait, which goes on waiting.
    fn start_reminder(&mut self, key: u64, fi: u16) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(path) = run.top(fi).map(|(_, frame)| {
            let mut p = frame.path.clone();
            p.push((frame.idx as u16, Seg::Remind));
            p
        }) else {
            return;
        };
        let fiber = Fiber {
            stack: vec![Frame {
                path,
                idx: 0,
                rep: None,
            }],
            wait: Wait::Ready,
            parent: None,
            done: false,
            attempt: 0,
            again: Vec::new(),
            lane: None,
        };
        let free = (0..run.fibers.len()).find(|&s| {
            run.fibers[s].done && !run.fibers.iter().any(|c| !c.done && c.parent == Some(s as u16))
        });
        let slot = match free {
            Some(s) => {
                run.fibers[s] = fiber;
                s
            }
            None => {
                run.fibers.push(fiber);
                run.fibers.len() - 1
            }
        };
        self.ready.push_back((key, slot as u16));
    }

    #[allow(clippy::too_many_arguments)]
    fn timed_out(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        trace: Option<usize>,
        stop: bool,
        step: &str,
    ) {
        self.trace_end(key, trace, now, "timed_out", None);
        let late = self.runs.get(&key).and_then(|r| {
            let (s, frame) = r.top(fi)?;
            match &s.what {
                Do::WaitUntil {
                    timed_out: Some(e), ..
                }
                | Do::WaitFor {
                    timed_out: Some(e), ..
                } if !e.is_empty() => {
                    let mut p = frame.path.clone();
                    p.push((frame.idx as u16, Seg::TimedOut));
                    Some(p)
                }
                _ => None,
            }
        });
        if let Some(p) = late {
            // The wait is over; its frame stays on the wait, which is done once these steps are.
            if let Some(f) = self
                .runs
                .get_mut(&key)
                .and_then(|r| r.fibers.get_mut(fi as usize))
            {
                let w = std::mem::replace(&mut f.wait, Wait::Ready);
                self.disarm(key, fi, &w);
            }
            self.push_frame(key, fi, p, None);
            self.ready.push_back((key, fi));
        } else if stop {
            self.end_run(home, now, key, "stopped", Some(format!("{step} timed out")));
        } else {
            self.resume(key, fi);
        }
    }
}

/// The frames that put a run at step `id`: one per list the step is in,
/// from the outermost, each at the step that holds the next.
fn stack_to(doc: &Document, id: &str) -> Option<Vec<Frame>> {
    fn find(list: &[Step], path: &Path, id: &str, out: &mut Vec<Frame>) -> bool {
        for (i, s) in list.iter().enumerate() {
            let here = Frame {
                path: path.clone(),
                idx: i,
                rep: None,
            };
            if s.id == id {
                out.push(here);
                return true;
            }
            let mut inner: Vec<(Seg, &[Step])> = Vec::new();
            match &s.what {
                Do::If { branches, otherwise } => {
                    for (b, br) in branches.iter().enumerate() {
                        inner.push((Seg::Branch(b as u8), &br.then));
                    }
                    if let Some(e) = otherwise {
                        inner.push((Seg::Else, e));
                    }
                }
                Do::Repeat { steps, .. } => inner.push((Seg::Body, steps)),
                Do::Parallel { branches, .. } => {
                    for (b, br) in branches.iter().enumerate() {
                        inner.push((Seg::Par(b as u8), br));
                    }
                }
                Do::WaitUntil {
                    timed_out, reminder, ..
                }
                | Do::WaitFor {
                    timed_out, reminder, ..
                } => {
                    if let Some(e) = timed_out {
                        inner.push((Seg::TimedOut, e));
                    }
                    if let Some(r) = reminder {
                        inner.push((Seg::Remind, &r.steps));
                    }
                }
                Do::Command { failed: Some(e), .. }
                | Do::AskAi { failed: Some(e), .. }
                | Do::WebRequest { failed: Some(e), .. }
                | Do::SendMessage { failed: Some(e), .. }
                | Do::Say { failed: Some(e), .. } => inner.push((Seg::Failed, e)),
                _ => {}
            }
            for (seg, l) in inner {
                let mut p = path.clone();
                p.push((i as u16, seg));
                out.push(here.clone());
                if find(l, &p, id, out) {
                    return true;
                }
                out.pop();
            }
        }
        false
    }
    let mut out = Vec::new();
    find(doc.steps(), &Vec::new(), id, &mut out).then_some(out)
}

/// When a wait's reminder runs, if it has one.
fn remind_at(r: Option<&doc::Reminder>, now: i64) -> Option<i64> {
    r.and_then(|r| r.after.ms())
        .map(|ms| now + ms.clamp(0, MAX_WAIT_MS))
}

/// When fiber `fi` is in the steps a wait runs on its limit, or a command
/// when it does not succeed: the step's id, whether the run stops once they
/// are done, and whether they are a command's.
fn stop_after_own_steps(run: Option<&Run>, fi: u16) -> Option<(String, bool, bool)> {
    let run = run?;
    let frame = run.fibers.get(fi as usize)?.stack.last()?;
    let ((idx, seg), parent) = frame.path.split_last()?;
    let step = resolve(&run.doc, parent)?.get(*idx as usize)?;
    match (&step.what, seg) {
        (Do::WaitUntil { on_timeout, .. } | Do::WaitFor { on_timeout, .. }, Seg::TimedOut) => {
            Some((step.id.clone(), *on_timeout == Some(OnTimeout::Stop), false))
        }
        (
            Do::Command { .. }
            | Do::AskAi { .. }
            | Do::WebRequest { .. }
            | Do::Say { .. }
            | Do::SendMessage { .. },
            Seg::Failed,
        ) => Some((step.id.clone(), step.on_failure == Some(OnFailure::Stop), true)),
        _ => None,
    }
}

/// Whether a pending `for` of a `wait_for` still holds when it is due.
fn still_holds(home: &dyn Home, w: &When, facts: &Facts) -> bool {
    match w {
        When::ValueChanges {
            value:
                ValueRef::Ref {
                    device,
                    part,
                    capability,
                    value,
                },
            ..
        } => home.value(device, part, capability, value).is_some_and(|c| {
            let (kind, unit) = value_def(capability, value);
            !matches!(c.quality, Quality::Unknown | Quality::Unavailable)
                && match (&facts.value, from_data(&c.data, kind, unit)) {
                    (Some(a), Some(b)) => equal(a, &b) == Some(true),
                    _ => false,
                }
        }),
        _ => true,
    }
}

/// Whether a presence trigger is the household's to fire: the first of the
/// residents to arrive or to wake, the last to leave or to fall asleep, and
/// `everyone leaves`, which follow the household's changes.
fn by_household(who: &doc::Who, which: Option<Which>, change: PresenceChange) -> bool {
    use PresenceChange::*;
    match who {
        doc::Who::All(WhoAll::Everyone) => change == Leaves,
        doc::Who::All(WhoAll::Anyone) => matches!(
            (which, change),
            (Some(Which::First), Arrives | WakesUp) | (Some(Which::Last), Leaves | FallsAsleep)
        ),
        _ => false,
    }
}

/// Whether a person is so after a change: home, away, asleep at home, awake
/// at home, or in or out of a zone; `None` when the change does not look at
/// them (not known, or not at home for sleep).
fn is_so(p: &PersonInfo, change: PresenceChange, zone: Option<&str>) -> Option<bool> {
    let home = p.home?;
    if let Some(z) = zone {
        let inside = !home && p.zone.as_deref() == Some(z);
        return match change {
            PresenceChange::Arrives => Some(inside),
            PresenceChange::Leaves => Some(!inside),
            _ => None,
        };
    }
    match change {
        PresenceChange::Arrives => Some(home),
        PresenceChange::Leaves => Some(!home),
        PresenceChange::FallsAsleep => home.then_some(p.asleep),
        PresenceChange::WakesUp => home.then_some(!p.asleep),
    }
}

/// Whether a person's change fires a presence trigger: one at home fires
/// the triggers of the home's place, one at a zone (`zone`) those of that
/// zone. The home shows the new state already.
fn presence_matches(
    home: &dyn Home,
    w: &When,
    person: &str,
    change: PresenceChange,
    zone: Option<&str>,
) -> bool {
    let When::Presence {
        who,
        which,
        change: want,
        place,
    } = w
    else {
        return false;
    };
    let at_zone = doc::is_zone(place);
    if at_zone != zone.is_some() || (at_zone && zone != Some(place.as_str())) {
        return false;
    }
    if *want != change || (!at_zone && by_household(who, *which, change)) {
        return false;
    }
    let Some(me) = home.person(person).filter(|p| p.tracked) else {
        return false;
    };
    let member = |p: &PersonInfo| match who {
        doc::Who::All(WhoAll::Anyone | WhoAll::Everyone) => p.role == Role::Resident,
        doc::Who::All(WhoAll::Visitors) => p.role == Role::Visitor,
        doc::Who::People(list) => list.contains(&p.id),
    };
    if !member(&me) {
        return false;
    }
    let which = match who {
        doc::Who::All(WhoAll::Everyone) => Which::Last,
        _ => which.unwrap_or(Which::Each),
    };
    if which == Which::Each {
        return true;
    }
    // The others of them whose presence is known, and in scope for sleep.
    let others: Vec<bool> = home
        .person_ids()
        .iter()
        .filter(|id| id.as_str() != person)
        .filter_map(|id| home.person(id))
        .filter(|p| p.tracked && member(p))
        .filter_map(|p| is_so(&p, change, zone))
        .collect();
    match which {
        Which::First => !others.contains(&true),
        _ => !others.contains(&false),
    }
}

/// Whether a change of the home's mode fires a `home_mode` trigger.
fn mode_matches(w: &When, from: HomeMode, to: HomeMode) -> bool {
    let When::HomeMode { from: f, to: t } = w else {
        return false;
    };
    from != to && f.is_none_or(|f| f == from) && t.is_none_or(|t| t == to)
}

/// Whether a change of the household fires a presence trigger.
fn household_matches(w: &When, from: Occupancy, to: Occupancy, change: PresenceChange) -> bool {
    let When::Presence {
        who,
        which,
        change: want,
        place,
    } = w
    else {
        return false;
    };
    if *want != change || !by_household(who, *which, change) || from == to || doc::is_zone(place) {
        return false;
    }
    match change {
        PresenceChange::Arrives => from == Occupancy::NobodyHome,
        PresenceChange::Leaves => to == Occupancy::NobodyHome,
        PresenceChange::FallsAsleep => to == Occupancy::EveryoneAsleep,
        PresenceChange::WakesUp => from == Occupancy::EveryoneAsleep && to == Occupancy::SomeoneHome,
    }
}

/// `everyone` and `everyone_home` are the people who live here; a group of
/// people (`g_`) is its people when the step runs, the groups inside it
/// included, and each person is told once however often `to` names them.
fn recipients(home: &dyn Home, to: &Recipients) -> Vec<String> {
    let residents = home
        .person_ids()
        .into_iter()
        .filter_map(|id| home.person(&id))
        .filter(|p| p.role == Role::Resident);
    match to {
        Recipients::All(RecipientsAll::Everyone) => residents.map(|p| p.id).collect(),
        Recipients::All(RecipientsAll::EveryoneHome) => residents
            .filter(|p| p.tracked && p.home == Some(true))
            .map(|p| p.id)
            .collect(),
        Recipients::People(list) => {
            let mut out: Vec<String> = Vec::new();
            for id in list {
                let people = if doc::is_people_group(id) {
                    home.people_group(id).map(|g| g.people).unwrap_or_default()
                } else {
                    vec![id.clone()]
                };
                for p in people {
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
            out
        }
    }
}

/// Whether a part takes a `transition` with this command: the command has
/// the argument, and a capability with a `transition` feature lists it.
fn supports_transition(home: &dyn Home, device: &str, part: &str, capability: &str, command: &str) -> bool {
    let Some(cap) = Catalogue::get().capability(capability) else {
        return false;
    };
    let has_arg = cap
        .command(command)
        .is_some_and(|c| c.args.iter().any(|a| a.id == "transition"));
    if !has_arg {
        return false;
    }
    if !cap.features.iter().any(|f| f.id == "transition") {
        return true;
    }
    home.device(device)
        .and_then(|d| {
            d.part(part).and_then(|p| {
                p.capability(capability)
                    .map(|c| c.features.iter().any(|f| f == "transition"))
            })
        })
        .unwrap_or(false)
}

/// The commands that put remembered settings back, part by part: what was
/// on or open is turned on or opened first; what was off or closed is
/// turned off or closed last, and a media player is played, paused or
/// stopped last (after its volume); the other settings go in the order the
/// snapshot listed them.
fn restore_commands(home: &dyn Home, items: &[crate::value::Snap], transition: Option<i64>) -> Vec<Cmd> {
    let mut parts: Vec<(String, String)> = Vec::new();
    for it in items {
        let k = (it.device.clone(), it.part.clone());
        if !parts.contains(&k) {
            parts.push(k);
        }
    }
    let phase = |command: &str| match command {
        "turn_on" | "open" => 0,
        "turn_off" | "close" | "play" | "pause" | "stop" => 2,
        _ => 1,
    };
    let mut out = Vec::new();
    for (d, p) in parts {
        let mut cmds: Vec<(u8, Cmd)> = Vec::new();
        for it in items.iter().filter(|i| i.device == d && i.part == p) {
            let Some((command, arg)) = check::restore_command(&it.capability, &it.value, &it.data) else {
                continue;
            };
            let mut args = BTreeMap::new();
            if let Some(a) = arg {
                args.insert(a.to_owned(), it.data.clone());
            }
            if let Some(ms) = transition
                && supports_transition(home, &d, &p, &it.capability, command)
            {
                args.insert(
                    "transition".into(),
                    Data::Text(homesm_base::time::format_duration(ms)),
                );
            }
            cmds.push((
                phase(command),
                Cmd {
                    device: d.clone(),
                    part: p.clone(),
                    capability: it.capability.clone(),
                    command: command.to_owned(),
                    args,
                    words: Vec::new(),
                },
            ));
        }
        cmds.sort_by_key(|(ph, _)| *ph);
        out.extend(cmds.into_iter().map(|(_, c)| c));
    }
    out
}

/// A part as a person knows it: the device's name, and the part's id when
/// it is not the device's only part `main`.
fn part_name(home: &dyn Home, device: &str, part: &str) -> String {
    let name = home.device(device).map_or_else(|| device.to_owned(), |d| d.name);
    if part == "main" {
        name
    } else {
        format!("{name} {part}")
    }
}

fn operation_json(
    id: &str,
    group: bool,
    ops: &[OpState],
    started: i64,
    ended: Option<i64>,
    state: Option<Outcome>,
) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(id));
    m.insert(
        "kind".into(),
        json!(if group { "group_command" } else { "command" }),
    );
    m.insert("state".into(), json!(state.map_or("running", Outcome::as_str)));
    m.insert("started".into(), json!(format_rfc3339(started)));
    if let Some(e) = ended {
        m.insert("ended".into(), json!(format_rfc3339(e)));
    }
    if !group && let Some(e) = ops.first().and_then(|o| o.evidence.as_ref()) {
        m.insert("evidence".into(), json!(e));
    }
    if !group
        && ops.len() == 1
        && let Some(q) = ops.first().and_then(|o| o.quiet_hours.as_ref())
    {
        m.insert("quiet_hours".into(), q.clone());
    }
    if group || ops.len() > 1 {
        let parts: Vec<Value> = ops
            .iter()
            .map(|o| {
                let mut p = Map::new();
                p.insert("device".into(), json!(o.device));
                p.insert("part".into(), json!(o.part));
                p.insert(
                    "state".into(),
                    json!(o.outcome.map_or("running", Outcome::as_str)),
                );
                p.insert("capability".into(), json!(o.capability));
                p.insert("command".into(), json!(o.command));
                p.insert("op".into(), json!(o.op));
                if let Some(e) = &o.evidence {
                    p.insert("evidence".into(), json!(e));
                }
                if let Some(q) = &o.quiet_hours {
                    p.insert("quiet_hours".into(), q.clone());
                }
                Value::Object(p)
            })
            .collect();
        m.insert("parts".into(), Value::Array(parts));
    }
    Value::Object(m)
}

fn run_var_is_text(doc: &Document, name: &str) -> bool {
    let vars: Vec<&doc::Variable> = match doc {
        Document::Rule(r) => r.variables.iter().flatten().collect(),
        Document::Routine(r) => r.variables.iter().flatten().collect(),
        _ => Vec::new(),
    };
    vars.iter().any(|v| v.name == name && v.ty == doc::VarType::Text)
}

/// A routine's argument given as plain JSON (`"PT30S"`, `60`), read as the
/// parameter's type.
fn plain_value(v: &Value, want: &Ty, unit: Option<&str>) -> Option<Val> {
    Some(match (want, v) {
        (Ty::Bool, Value::Bool(b)) => Val::Bool(*b),
        (Ty::Num(_), Value::Number(n)) => {
            let (n, u) = crate::value::to_stored(n.as_f64()?, unit)?;
            Val::Num(n, u)
        }
        (Ty::Text, Value::String(s)) => Val::Text(s.clone()),
        (Ty::Opt(_), Value::String(s)) => Val::Opt(s.clone()),
        (Ty::Person, Value::String(s)) if doc::is_person(s) => Val::Person(s.clone()),
        (Ty::Place, Value::String(s)) if doc::is_presence_place(s) => Val::Place(s.clone()),
        (Ty::Duration, Value::String(s)) => Val::Duration(homesm_base::time::parse_duration(s)?),
        (Ty::TimeOfDay, Value::String(s)) => Val::TimeOfDay(parse_time_of_day(s)?),
        (Ty::Instant, Value::String(s)) => Val::Instant(homesm_base::time::parse_rfc3339(s)?),
        (Ty::Instant, Value::Number(n)) => Val::Instant(n.as_i64()?),
        (Ty::Color, Value::Object(_)) => {
            let c: homesm_base::Color = serde_json::from_value(v.clone()).ok()?;
            if !c.is_valid() {
                return None;
            }
            Val::Color(c)
        }
        _ => return None,
    })
}

/// Whether a value fits a parameter's type.
fn fits(v: &Val, t: &Ty) -> bool {
    match (v, t) {
        (_, Ty::Any) => true,
        (Val::Bool(_), Ty::Bool) => true,
        (Val::Num(_, u), Ty::Num(q)) => u.0.and_then(crate::value::measure) == *q,
        (Val::Text(_), Ty::Text)
        | (Val::Opt(_), Ty::Opt(_))
        | (Val::Person(_), Ty::Person)
        | (Val::Place(_), Ty::Place) => true,
        (Val::Duration(_), Ty::Duration)
        | (Val::TimeOfDay(_), Ty::TimeOfDay)
        | (Val::Color(_), Ty::Color)
        | (Val::Instant(_), Ty::Instant) => true,
        (Val::List(_), Ty::List(_)) => true,
        _ => false,
    }
}

fn describe_ty(t: &Ty) -> String {
    match t {
        Ty::Bool => "true or false".into(),
        Ty::Num(None) => "a plain number".into(),
        Ty::Num(Some(q)) => format!("a {q}"),
        Ty::Text => "text".into(),
        Ty::Opt(_) => "one of a list".into(),
        Ty::Duration => "a duration such as PT30S".into(),
        Ty::TimeOfDay => "a time of day such as 22:30".into(),
        Ty::Color => "a colour".into(),
        Ty::Person => "a person id".into(),
        Ty::Place => "the home's place or a zone's id".into(),
        Ty::Instant => "an instant".into(),
        Ty::List(_) => "a list".into(),
        Ty::Any | Ty::Snapshot => "a value".into(),
    }
}
