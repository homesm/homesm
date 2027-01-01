//! The engine's side of chat (docs/contracts/rules.md, "Chat", "Causes and
//! loops"): a message the home hears as an input that starts rules and ends
//! a `wait_for`; the answers to a `send_message` (a button, a reply in
//! words) with who gave them; the person behind a run; the pace of the
//! home's messages; the mark under a message said to the home.
//!
//! The engine knows nothing of chat's store. The core feeds it what was
//! stored ([`Engine::on_message`]), what it stored for a step
//! ([`Engine::on_message_stored`]) and what was pressed
//! ([`Engine::on_message_answer`]); what the engine asks for is an
//! [`Output`] (`Message`, `MessageMark`, `MessageWaitOver`, `SaveRuns`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use homesm_base::time::{DAY, HOUR, MINUTE, SECOND};
use homesm_base::{Cause, CauseBy};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use super::{DocKind, Engine, Flow, Output, Run, Sub, Wait, run_var_is_text};
use crate::Home;
use crate::doc::{self, ActionDef, Conversation, Do, Document, Mention, Step, When};
use crate::eval::CONVERSATION;
use crate::value::{Facts, Said, Val};

/// A message that waited longer than this on the writer's device before it
/// arrived starts no rule, and its mark is "Came too late".
pub const MESSAGE_LATE_MS: i64 = 10 * MINUTE;
/// How long a `send_message` waits for chat to say it stored the message
/// (the core stores it in one step of its writer); then the step fails.
pub const STORE_LIMIT_MS: i64 = 10 * SECOND;
/// How long after a step hands its message over the core may still store
/// it (`Output::Message::store_by`); after that it writes nothing. Shorter
/// than [`STORE_LIMIT_MS`], so a message stored at all is stored before the
/// step gives up on it, and none is stored for a step that already failed.
pub const STORE_BY_MS: i64 = 8 * SECOND;

/// Rule health's codes for chat a run met (rules.md, "Rule health").
pub const NOT_MEMBER: &str = "not_member";
pub const LIMIT_REACHED: &str = "limit_reached";

/// The messages a run keeps of those its waits took as their answers, the
/// newest: chat writes that a message's work was done at the core's minute,
/// so a power cut hands over again only what was stored in the minute
/// before it, and a run takes one message for each wait it leaves. A run
/// that took more in that minute (a wait for a message in a quick repeat)
/// may hear its oldest of them again as a new message.
pub const MAX_TOOK: usize = 8;

/// Keeps a message a run's wait took as its answer, the oldest let go
/// beyond [`MAX_TOOK`].
pub(super) fn took(list: &mut Vec<String>, id: &str) {
    if list.iter().any(|t| t == id) {
        return;
    }
    list.push(id.to_owned());
    let over = list.len().saturating_sub(MAX_TOOK);
    list.drain(..over);
}

/// The suffix of the run's id in a cause (`Cause::parent`) while the run
/// has a person behind it at that moment: `op_run_…_p`. A run's own id has
/// no suffix and never changes. A rule that a change with such a cause
/// starts looks the run up (in progress, then the ring of ended runs) and
/// takes its person; when it can no longer be found, the person is lost and
/// has no right (docs/contracts/rules.md, "A run's person is never lost").
/// A cause without it has nobody behind it. The form travels in the cause
/// itself, so the shared crates' `Cause` stays as it is.
pub const PERSON_CAUSE_MARK: &str = "_p";

/// Whether a cause's id of a run (`Cause::parent`) says that a person stood
/// behind the run when it caused the change.
pub fn cause_has_person(id: &str) -> bool {
    id.starts_with("op_run_") && id.ends_with(PERSON_CAUSE_MARK)
}

/// The run's own id from a cause's id of a run (`Cause::parent`): the
/// suffix [`PERSON_CAUSE_MARK`] taken off. Everything that finds a run from
/// a cause uses it (the engine, the API's run lookup, the activity log's
/// link); an id that is not a run's is given back as it is.
pub fn run_of_cause(id: &str) -> &str {
    if cause_has_person(id) {
        &id[..id.len() - PERSON_CAUSE_MARK.len()]
    } else {
        id
    }
}

/// The cause of a change that a person stood behind whose run the core no
/// longer knows (it let the value's cause go to keep its bound): it names
/// no run, so a rule it starts judges as from a person with no right, never
/// as from nobody (docs/contracts/rules.md, "A run's person is never
/// lost").
pub fn lost_cause() -> Cause {
    Cause {
        by: CauseBy::Rule,
        id: None,
        parent: Some(format!("op_run_lost{PERSON_CAUSE_MARK}")),
    }
}

/// The cause's id of a run: its own id, with [`PERSON_CAUSE_MARK`] while a
/// person stands behind it.
pub(super) fn cause_id(run: &str, person: bool) -> String {
    if person {
        format!("{run}{PERSON_CAUSE_MARK}")
    } else {
        run.to_owned()
    }
}

/// The person behind a run (docs/contracts/rules.md, "The person behind a
/// run"), as every command the run puts out carries it. The core judges the
/// command by it; the engine only carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPerson {
    /// `None`: a person stood behind the run and can no longer be found;
    /// the core judges the command as from a person with no right.
    pub person: Option<String>,
    /// Whether they were at home (on the home network) when they wrote or
    /// answered: a later command is judged with it.
    pub at_home: bool,
    /// The rule names them (`from`, `answer_from`, a notification's `to`):
    /// a command to a kind that is not protected is sent as any rule's.
    /// It holds for the naming rule's run and the routines and scenes it
    /// runs, not for rules its changes start.
    pub named: bool,
}

impl RunPerson {
    /// A person who can no longer be found: no right.
    pub fn lost() -> RunPerson {
        RunPerson {
            person: None,
            at_home: false,
            named: false,
        }
    }
}

/// Who gave an answer, as the core knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answerer {
    pub person: String,
    /// Whether they were at home (on the home network) when they answered.
    pub at_home: bool,
}

/// The key of a message a `send_message` writes: the run, the step, and
/// which pass of the step it is in that run. Chat answers the same key with
/// the message it already stored, so a step a restart runs again never
/// writes twice; the message names the run and the step that wait for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageKey {
    pub run: String,
    pub step: String,
    /// From 1.
    pub pass: u32,
}

impl MessageKey {
    /// As one text: `<run>/<step>/<pass>`.
    pub fn as_text(&self) -> String {
        format!("{}/{}/{}", self.run, self.step, self.pass)
    }
    /// Reads [`MessageKey::as_text`].
    pub fn parse(s: &str) -> Option<MessageKey> {
        let mut it = s.rsplitn(3, '/');
        let pass = it.next()?.parse().ok()?;
        let step = it.next()?.to_owned();
        let run = it.next()?.to_owned();
        (!run.is_empty() && !step.is_empty()).then_some(MessageKey { run, step, pass })
    }
}

/// A message of chat the home is in, as the core tells the engine once it
/// stored it (rules.md, "When it fires"). An edit, a removal, a reaction, a
/// pin and a press of a button are not messages.
#[derive(Clone, PartialEq)]
pub struct MessageIn {
    /// Its id (`m_…`).
    pub id: String,
    /// `home` for Family, else its `cv_` id.
    pub conversation: String,
    /// The person who wrote it; `None` for a message of the home's own,
    /// which starts nothing.
    pub writer: Option<String>,
    /// Whether the writer was at home (on the home network) when they wrote.
    pub at_home: bool,
    /// Its words without the mention of the home.
    pub text: String,
    pub picture: bool,
    /// It mentions @Home, or replies to one of the home's messages.
    pub said_to_home: bool,
    /// Written at a wall panel: it starts nothing and answers nothing.
    pub at_panel: bool,
    /// How long it waited on the writer's device before it arrived.
    pub waited_ms: i64,
    /// The home's message it replies to, by that message's key.
    pub reply_to: Option<MessageKey>,
}

impl std::fmt::Debug for MessageIn {
    /// Without its words.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageIn")
            .field("id", &self.id)
            .field("conversation", &self.conversation)
            .field("writer", &self.writer)
            .field("text", &crate::value::placeholder(self.text.chars().count()))
            .field("said_to_home", &self.said_to_home)
            .finish_non_exhaustive()
    }
}

/// What a message started ([`Engine::on_message`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heard {
    /// A waiting `send_message` took it as its reply: it starts nothing.
    pub reply: bool,
    /// A waiting `wait_for` of a message took it: it starts nothing and
    /// gets no mark.
    pub wait_for: bool,
    /// Runs it started or queued.
    pub runs: usize,
}

/// What chat did with a step's message ([`Engine::on_message_stored`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// Stored now: the message's id.
    Stored(String),
    /// Stored before with the same key (a step a restart ran again): the
    /// message's id, when it was written, and when its buttons stop working
    /// as stored. The step's wait ends then, never later from the restart.
    Again { id: String, at: i64, until: Option<i64> },
    /// The conversation has no member but the home: nothing was written.
    Nobody,
    /// Nothing was written: `chat_off`, `not_member`, `limit_reached` or
    /// `failed`, with why (`storage_low`, too long).
    Refused { code: String, why: String },
}

/// What became of a press of a message's button ([`Engine::on_message_answer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// It ended the wait.
    Answered,
    /// A routine's button: its run (or why it did not start); the wait goes on.
    Routine(Result<String, String>),
    /// From someone whose answer does not count, or not a button of the
    /// message: refused, the wait goes on.
    Refused,
    /// Nothing waits for an answer to that message.
    NotWaiting,
}

/// The mark under a message said to the home (rules.md, "The mark under a
/// message said to the home").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkKind {
    Done,
    /// "Home has nothing for this".
    Nothing,
    NotAllowed,
    /// It waited more than 10 minutes before it arrived.
    TooLate,
}

impl MarkKind {
    /// As the API's `ChatMessage.handled.as`.
    pub fn as_str(self) -> &'static str {
        match self {
            MarkKind::Done => "done",
            MarkKind::Nothing => "nothing",
            MarkKind::NotAllowed => "not_allowed",
            MarkKind::TooLate => "too_late",
        }
    }
}

/// A person's words in a message part: only where the check let them go
/// (the very conversation, or one that allows passing on). Its `Debug` is
/// the placeholder.
#[derive(Clone, PartialEq)]
pub struct PartWords(pub String);

impl std::fmt::Debug for PartWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::value::placeholder(self.0.chars().count()))
    }
}

/// A value of a message, shown in each reader's language and units.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageValue {
    /// In `unit` (a unit of `contracts/units.yaml`), or a plain number.
    Number { number: f64, unit: Option<String> },
    /// Milliseconds.
    Duration(i64),
    /// Milliseconds since 1970 UTC.
    Instant(i64),
    /// Seconds since midnight.
    Time(u32),
    /// An option, with the capability and the field it is of when known,
    /// so that it can be translated.
    Option {
        option: String,
        capability: Option<String>,
        field: Option<String>,
    },
}

/// One part of a `send_message`'s text, as the engine hands it to the core:
/// parts, not a written text (rules.md, "The step `send_message`").
#[derive(Debug, Clone, PartialEq)]
pub enum MessagePart {
    /// Words: written text, a list, true or false, "–" for no result.
    Text(String),
    /// A person's words the run holds.
    Words(PartWords),
    Value(MessageValue),
    /// A person, as their name, which alerts nobody.
    Person {
        id: String,
        name: String,
    },
}

/// Whom a message mentions: the conversation's members, or people (groups
/// already worked out, each once). The core alerts those who are members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageMention {
    Everyone,
    People(Vec<String>),
}

/// What a message replies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageReplyTo {
    /// The message that started the run, by its id.
    Message(String),
    /// The latest message a `send_message` step of this run wrote, by its key.
    Key(MessageKey),
}

/// The mark a run sets under the message that started it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Mark {
    pub message: String,
    pub conversation: String,
    pub rule: String,
    /// The run that sets it, for a routine's run it ran; `None`: this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// What was told so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<MarkKind>,
    /// A command was left out (`not_allowed`).
    #[serde(default)]
    pub not_allowed: bool,
}

/// The message that started a run: its id and conversation (not words).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Started {
    pub message: String,
    pub conversation: String,
}

/// What a run starts with besides its facts: the person behind it, the
/// mark it sets, the message that started it.
#[derive(Debug, Clone, Default)]
pub(super) struct Carry {
    pub behind: Option<RunPerson>,
    /// `behind` was already worked out from the cause (a `for` keeps the
    /// person it resolved when the change arrived): not read again.
    pub resolved: bool,
    pub mark: Option<Mark>,
    pub message: Option<Started>,
}

/// The moments of the last `limit` things in `span`. It holds at most
/// `limit` moments, since one is added only while there is room.
#[derive(Debug, Clone)]
struct Window {
    at: VecDeque<i64>,
}

impl Window {
    fn new() -> Window {
        Window { at: VecDeque::new() }
    }
    fn room(&mut self, now: i64, span: i64, limit: usize) -> bool {
        while self.at.front().is_some_and(|t| *t <= now - span) {
            self.at.pop_front();
        }
        self.at.len() < limit
    }
    fn take(&mut self, now: i64) {
        self.at.push_back(now);
    }
}

/// Messages from automations into one conversation in a minute.
pub const PACE_CONVERSATION: (usize, i64) = (10, MINUTE);
/// Messages from one rule (or routine) in an hour.
pub const PACE_RULE: (usize, i64) = (60, HOUR);
/// Messages from automations in a home in a day.
pub const PACE_HOME: (usize, i64) = (300, DAY);
/// Mentions of `everyone` in one conversation in 10 minutes.
pub const PACE_EVERYONE: (usize, i64) = (1, 10 * MINUTE);
/// Starts of one rule by messages in a minute.
pub const PACE_STARTS: (usize, i64) = (20, MINUTE);
/// Conversations, and documents, whose pace is followed at once: a home has
/// at most 200 conversations and 1,000 documents (api.md, rules.md); one
/// more drops those whose windows are empty, and beyond that is refused.
const PACED_CONVERSATIONS: usize = 256;
const PACED_DOCUMENTS: usize = 1000;

/// When a step's message was counted in the pace of the home's messages
/// ([`Pace::message`]), so that what chat did not store is given back
/// ([`Pace::give_back`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Paced {
    pub at: i64,
    pub everyone: bool,
}

/// The pace of the home's messages and of rules started by messages
/// (rules.md, "Pace"), in memory: a restart starts it again.
#[derive(Debug, Default)]
pub(super) struct Pace {
    conversations: HashMap<String, Window>,
    everyone: HashMap<String, Window>,
    documents: HashMap<(DocKind, String), Window>,
    home: Option<Window>,
    starts: HashMap<String, Window>,
}

fn slot<'m, K: std::hash::Hash + Eq + Clone>(
    map: &'m mut HashMap<K, Window>,
    k: &K,
    max: usize,
    now: i64,
    span: i64,
) -> Option<&'m mut Window> {
    if !map.contains_key(k) && map.len() >= max {
        map.retain(|_, w| {
            w.room(now, span, usize::MAX);
            !w.at.is_empty()
        });
        if map.len() >= max {
            return None;
        }
    }
    Some(map.entry(k.clone()).or_insert_with(Window::new))
}

impl Pace {
    /// Whether a message from the document into the conversation may be
    /// written now; if so it is counted. `Err` says which limit it reached.
    pub fn message(
        &mut self,
        now: i64,
        conversation: &str,
        doc: (DocKind, &str),
        everyone: bool,
    ) -> Result<(), String> {
        let conv = conversation.to_owned();
        let d = (doc.0, doc.1.to_owned());
        let full = "automations wrote too much".to_owned();
        let ok_conv = slot(
            &mut self.conversations,
            &conv,
            PACED_CONVERSATIONS,
            now,
            PACE_CONVERSATION.1,
        )
        .ok_or_else(|| full.clone())?
        .room(now, PACE_CONVERSATION.1, PACE_CONVERSATION.0);
        if !ok_conv {
            return Err(format!(
                "automations wrote {} messages into this conversation in the last minute, the most there may be",
                PACE_CONVERSATION.0
            ));
        }
        let ok_doc = slot(&mut self.documents, &d, PACED_DOCUMENTS, now, PACE_RULE.1)
            .ok_or_else(|| full.clone())?
            .room(now, PACE_RULE.1, PACE_RULE.0);
        if !ok_doc {
            return Err(format!(
                "it wrote {} messages in the last hour, the most there may be",
                PACE_RULE.0
            ));
        }
        let home = self.home.get_or_insert_with(Window::new);
        if !home.room(now, PACE_HOME.1, PACE_HOME.0) {
            return Err(format!(
                "automations wrote {} messages in this home in the last day, the most there may be",
                PACE_HOME.0
            ));
        }
        if everyone {
            let ok = slot(
                &mut self.everyone,
                &conv,
                PACED_CONVERSATIONS,
                now,
                PACE_EVERYONE.1,
            )
            .ok_or_else(|| full.clone())?
            .room(now, PACE_EVERYONE.1, PACE_EVERYONE.0);
            if !ok {
                return Err(
                    "an automation mentioned everyone in this conversation in the last 10 minutes".into(),
                );
            }
        }
        // Every limit has room: count it in each.
        for w in [
            self.conversations.get_mut(&conv),
            self.documents.get_mut(&d),
            self.home.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            w.take(now);
        }
        if everyone && let Some(w) = self.everyone.get_mut(&conv) {
            w.take(now);
        }
        Ok(())
    }

    /// A message counted at `at` that chat did not store (it refused it,
    /// there was nobody, or the store's time ran out): given back to each
    /// limit it was counted in, as the core gives back its own pace. Nothing
    /// when it is no longer in a window, or after a restart.
    pub fn give_back(&mut self, at: i64, conversation: &str, doc: (DocKind, &str), everyone: bool) {
        let d = (doc.0, doc.1.to_owned());
        let mut windows = vec![
            self.conversations.get_mut(conversation),
            self.documents.get_mut(&d),
            self.home.as_mut(),
        ];
        if everyone {
            windows.push(self.everyone.get_mut(conversation));
        }
        for w in windows.into_iter().flatten() {
            if let Some(i) = w.at.iter().rposition(|t| *t == at) {
                w.at.remove(i);
            }
        }
    }

    /// Whether a message may start the rule now. It is counted only once it
    /// ran or waits its turn ([`Pace::started`]).
    pub fn may_start(&mut self, now: i64, rule: &str) -> Result<(), String> {
        let w = slot(
            &mut self.starts,
            &rule.to_owned(),
            PACED_DOCUMENTS,
            now,
            PACE_STARTS.1,
        )
        .ok_or_else(|| "too many rules were started by messages".to_owned())?;
        if !w.room(now, PACE_STARTS.1, PACE_STARTS.0) {
            return Err(format!(
                "messages started it {} times in the last minute, the most there may be",
                PACE_STARTS.0
            ));
        }
        Ok(())
    }

    /// A message started the rule (it ran or waits its turn): counted.
    /// Only after [`Pace::may_start`] gave room, so the window stays within
    /// its limit.
    pub fn started(&mut self, now: i64, rule: &str) {
        if let Some(w) = self.starts.get_mut(rule)
            && w.room(now, PACE_STARTS.1, PACE_STARTS.0)
        {
            w.take(now);
        }
    }
}

/// The people a list of people and groups names now, each once.
pub(super) fn people_of(home: &dyn Home, list: &[String]) -> Vec<String> {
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

/// The members whose answer counts: `answer_from`, else the people
/// mentioned, else every member.
pub(super) fn counted(
    home: &dyn Home,
    answer_from: Option<&[String]>,
    mention: Option<&Mention>,
    members: &[String],
) -> Vec<String> {
    let named = match (answer_from, mention) {
        (Some(list), _) => people_of(home, list),
        (None, Some(Mention::People(list))) => people_of(home, list),
        (None, Some(Mention::Everyone) | None) => return members.to_vec(),
    };
    named.into_iter().filter(|p| members.contains(p)).collect()
}

/// Whether a `message` trigger (or a `wait_for` of one) hears this message
/// in this conversation, apart from its saver: where, from whom, the words,
/// a picture.
fn hears(home: &dyn Home, w: &When, m: &MessageIn, writer: &str) -> Option<bool> {
    let When::Message {
        in_,
        from,
        words,
        with_picture,
    } = w
    else {
        return None;
    };
    let here = match in_ {
        Conversation::Home => m.conversation == "home",
        Conversation::Id(c) => *c == m.conversation,
        Conversation::Any => true,
    };
    let by = from
        .as_deref()
        .is_none_or(|f| people_of(home, f).iter().any(|p| p == writer));
    let said = words.as_ref().is_none_or(|w| crate::words_match(w, &m.text));
    let pic = with_picture.is_none_or(|p| p == m.picture);
    Some(here && by && said && pic)
}

/// Whether a trigger's `from` names the person.
fn names(home: &dyn Home, w: &When, person: &str) -> bool {
    matches!(w, When::Message { from: Some(f), .. } if people_of(home, f).iter().any(|p| p == person))
}

/// The facts of a run a message started.
fn message_facts(trigger: &str, now: i64, m: &MessageIn, writer: &str, w: &When) -> Facts {
    let mut extra = Map::new();
    extra.insert(CONVERSATION.into(), json!(m.conversation));
    if let When::Message { words: Some(ws), .. } = w {
        let kind = match ws {
            doc::Words::Contains(_) => "contains",
            doc::Words::StartsWith(_) => "starts_with",
            doc::Words::Equals(_) => "equals",
        };
        // A comparison that read the words keeps its result.
        extra.insert("matched".into(), json!(kind));
    }
    Facts {
        id: Some(trigger.to_owned()),
        at: now,
        person: Some(writer.to_owned()),
        said: Some(Said::new(&m.text, Some((writer.to_owned(), m.id.clone())))),
        extra,
        ..Facts::default()
    }
}

impl Engine {
    /// A message of chat was stored that the home is in (rules.md, "When it
    /// fires"). A reply in words to a message a `send_message` waits for,
    /// from someone whose answer counts, is that step's answer and starts
    /// nothing. Otherwise it starts the rules whose `message` trigger hears
    /// it, and ends the `wait_for`s of one, when the home hears it (a
    /// conversation where it hears everything, or said to it), unless it is
    /// the home's own, written at a wall panel, or waited more than 10
    /// minutes. Under a message said to the home the engine puts out its
    /// mark (`Output::MessageMark`) when it is known: at once for "Came too
    /// late" and "Home has nothing for this", else when the first run it
    /// started ends or first waits. A replay hears no message.
    pub fn on_message(&mut self, home: &dyn Home, now: i64, m: &MessageIn) -> Heard {
        let mut heard = Heard::default();
        if self.replay || !home.chat_on() || m.at_panel {
            return heard;
        }
        // Taken by a waiting step before, and handed over again after a
        // power cut: still that step's answer, it starts nothing and gets no
        // mark.
        if self.took_before(&m.id) {
            return heard;
        }
        let Some(writer) = m.writer.clone() else {
            // The home's own messages start nothing.
            return heard;
        };
        if let Some(k) = &m.reply_to
            && self.take_reply(home, now, k, m, &writer)
        {
            heard.reply = true;
            self.pump(home, now);
            return heard;
        }
        let hears_all = home
            .conversation(&m.conversation)
            .is_some_and(|c| c.hears == crate::HomeHears::Everything);
        if !hears_all && !m.said_to_home {
            return heard;
        }
        let mark = |kind: MarkKind, rule: Option<String>| Output::MessageMark {
            message: m.id.clone(),
            conversation: m.conversation.clone(),
            mark: kind,
            rule,
        };
        if m.waited_ms > MESSAGE_LATE_MS {
            if m.said_to_home {
                self.push_output(mark(MarkKind::TooLate, None));
            }
            return heard;
        }
        let subs = self.index.messages.clone();
        // A `wait_for` of a message that takes it: the message is that
        // step's answer, starts nothing and gets no mark.
        for sub in &subs {
            let Sub::Run(key, fi) = sub else { continue };
            let (key, fi) = (*key, *fi);
            let Some(t) = self.waiting_trigger(key, fi) else {
                continue;
            };
            let Some((kind, id)) = self.runs.get(&key).map(|r| (r.kind, r.doc_id.clone())) else {
                continue;
            };
            if hears(home, &t.what, m, &writer) != Some(true) || !home.saver_may(kind, &id, &m.conversation) {
                continue;
            }
            // Its writer becomes the run's person; its words reach no step.
            let named = names(home, &t.what, &writer);
            if let Some(r) = self.runs.get_mut(&key) {
                r.behind = Some(RunPerson {
                    person: Some(writer.clone()),
                    at_home: m.at_home,
                    named,
                });
                took(&mut r.took, &m.id);
            }
            // The facts go only into the wait's note, the words as the
            // placeholder.
            let facts = message_facts(&t.id, now, m, &writer, &t.what);
            self.wait_for_done(home, now, key, fi, facts);
            heard.wait_for = true;
        }
        if heard.wait_for {
            self.pump(home, now);
            return heard;
        }
        let mut marked = !m.said_to_home;
        // One message starts a rule at most once, by its first trigger that
        // matches. At most one entry for each rule of the home (1,000
        // documents).
        let mut matched: HashSet<String> = HashSet::new();
        for sub in subs {
            let Sub::Trig(rule, i) = sub else { continue };
            if matched.contains(&rule) {
                continue;
            }
            let Some((doc, ti)) = self.rule_trigger(&rule, i) else {
                continue;
            };
            let Document::Rule(r) = doc.as_ref() else { continue };
            let t = &r.when[ti];
            if hears(home, &t.what, m, &writer) != Some(true) {
                continue;
            }
            let any = matches!(
                &t.what,
                When::Message {
                    in_: Conversation::Any,
                    ..
                }
            );
            let saver_may = home.saver_may(DocKind::Rule, &rule, &m.conversation);
            // `any` is only the conversations its saver is in: there it does
            // not match.
            if any && !saver_may {
                continue;
            }
            matched.insert(rule.clone());
            let facts = message_facts(&t.id, now, m, &writer, &t.what);
            if !saver_may {
                let why = format!(
                    "not_member: the person who last saved it is not a member of {}",
                    m.conversation
                );
                self.chat_issue(DocKind::Rule, &rule, NOT_MEMBER, now);
                self.ignored(now, DocKind::Rule, &rule, &facts, None, &why);
                continue;
            }
            if let Err(why) = self.pace.may_start(now, &rule) {
                self.chat_issue(DocKind::Rule, &rule, LIMIT_REACHED, now);
                self.ignored(
                    now,
                    DocKind::Rule,
                    &rule,
                    &facts,
                    None,
                    &format!("limit_reached: {why}"),
                );
                continue;
            }
            let carry = Carry {
                behind: Some(RunPerson {
                    person: Some(writer.clone()),
                    at_home: m.at_home,
                    named: names(home, &t.what, &writer),
                }),
                resolved: true,
                mark: (!marked).then(|| Mark {
                    message: m.id.clone(),
                    conversation: m.conversation.clone(),
                    rule: rule.clone(),
                    root: None,
                    told: None,
                    not_allowed: false,
                }),
                message: Some(Started {
                    message: m.id.clone(),
                    conversation: m.conversation.clone(),
                }),
            };
            // Counted only when it ran or waits its turn.
            if self.fire_carry(home, now, &rule, i, facts, None, carry) {
                self.pace.started(now, &rule);
                heard.runs += 1;
                marked = true;
            }
        }
        if !marked {
            self.push_output(mark(MarkKind::Nothing, None));
        }
        self.pump(home, now);
        heard
    }

    /// A reply in words to the message `k`: the wait of its step takes it
    /// when it waits for one (`reply_into`) and the writer's answer counts.
    fn take_reply(&mut self, home: &dyn Home, now: i64, k: &MessageKey, m: &MessageIn, writer: &str) -> bool {
        let Some((key, fi)) = self.message_wait(k) else {
            return false;
        };
        let Some((step, conversation)) = self.waiting_step(key, fi) else {
            return false;
        };
        let Do::SendMessage {
            reply_into: Some(into),
            answer_into,
            answered_by_into,
            answer_from,
            mention,
            ..
        } = &step.what
        else {
            return false;
        };
        let members = home
            .conversation(&conversation)
            .map(|c| c.members)
            .unwrap_or_default();
        let counts = counted(home, answer_from.as_deref(), mention.as_ref(), &members);
        if !counts.iter().any(|p| p == writer) {
            return false;
        }
        let named = answer_from
            .as_deref()
            .is_some_and(|f| people_of(home, f).iter().any(|p| p == writer));
        let said = Said::new(&m.text, Some((writer.to_owned(), m.id.clone())));
        let note = format!("replied by {writer}: {}", said.placeholder());
        let trace = self.wait_mut(key, fi).and_then(|w| w.trace());
        if let Some(run) = self.runs.get_mut(&key) {
            run.vars.insert(into.clone(), Val::Words(said));
            if let Some(v) = answered_by_into {
                run.vars.insert(v.clone(), Val::Person(writer.to_owned()));
            }
            if let Some(v) = answer_into {
                run.vars.remove(v);
            }
            run.behind = Some(RunPerson {
                person: Some(writer.to_owned()),
                at_home: m.at_home,
                named,
            });
            took(&mut run.took, &m.id);
        }
        self.trace_end(key, trace, now, "replied", Some(note));
        self.resume(key, fi);
        true
    }

    /// A person pressed a button of a message a `send_message` wrote (`id`
    /// as a notification's action id: the answer, or `routine.<id>`). An
    /// answer from someone whose answer counts ends the step's wait, puts
    /// the answer and who gave it in its variables, and makes them the
    /// run's person from then on. A routine's button runs its routine with
    /// the person who pressed it as its person, and does not end the wait;
    /// it works while the core keeps the button, whether a run still waits
    /// or not.
    pub fn on_message_answer(
        &mut self,
        home: &dyn Home,
        now: i64,
        k: &MessageKey,
        button: &str,
        by: &Answerer,
    ) -> Taken {
        if let Some(routine) = button.strip_prefix("routine.") {
            // While the run waits, only its own routine buttons.
            if let Some((key, fi)) = self.message_wait(k)
                && let Some((step, _)) = self.waiting_step(key, fi)
                && !step_has_button(&step, button)
            {
                return Taken::Refused;
            }
            let cause = Cause {
                by: CauseBy::Person,
                id: Some(by.person.clone()),
                parent: Some(k.run.clone()),
            };
            let carry = Carry {
                behind: Some(RunPerson {
                    person: Some(by.person.clone()),
                    at_home: by.at_home,
                    named: false,
                }),
                ..Carry::default()
            };
            let ran = self.try_run_carry(home, now, DocKind::Routine, routine, cause, carry);
            self.pump(home, now);
            return Taken::Routine(ran);
        }
        let Some((key, fi)) = self.message_wait(k) else {
            return Taken::NotWaiting;
        };
        let Some((step, conversation)) = self.waiting_step(key, fi) else {
            return Taken::NotWaiting;
        };
        let Do::SendMessage {
            answer_into,
            answered_by_into,
            reply_into,
            answer_from,
            mention,
            ..
        } = &step.what
        else {
            return Taken::NotWaiting;
        };
        if !step_has_button(&step, button) {
            return Taken::Refused;
        }
        let members = home
            .conversation(&conversation)
            .map(|c| c.members)
            .unwrap_or_default();
        if !counted(home, answer_from.as_deref(), mention.as_ref(), &members).contains(&by.person) {
            return Taken::Refused;
        }
        let named = answer_from
            .as_deref()
            .is_some_and(|f| people_of(home, f).contains(&by.person));
        let trace = self.wait_mut(key, fi).and_then(|w| w.trace());
        if let Some(run) = self.runs.get_mut(&key) {
            if let Some(v) = answer_into {
                let val = if run_var_is_text(&run.doc, v) {
                    Val::Text(button.to_owned())
                } else {
                    Val::Opt(button.to_owned())
                };
                run.vars.insert(v.clone(), val);
            }
            if let Some(v) = answered_by_into {
                run.vars.insert(v.clone(), Val::Person(by.person.clone()));
            }
            if let Some(v) = reply_into {
                run.vars.remove(v);
            }
            run.behind = Some(RunPerson {
                person: Some(by.person.clone()),
                at_home: by.at_home,
                named,
            });
        }
        let note = format!("answer: {button}, by {}", by.person);
        self.trace_end(key, trace, now, "answered", Some(note));
        self.resume(key, fi);
        self.pump(home, now);
        Taken::Answered
    }

    /// Whether a person's press of a button of the message `k` counts now,
    /// asked before the core stores the press ([`Engine::on_message_answer`]
    /// then takes it). A routine's button counts for anyone the core lets
    /// press it (the routine then judges them as its person), and while the
    /// step waits only one of that step's own; an answer counts while its
    /// step waits, from someone whose answer counts (`answer_from`, else the
    /// people mentioned, else every member). While the step waits for chat
    /// to say its message is stored, an answer does not count yet: the
    /// wait for it begins then. `None`: nothing waits for an answer to that
    /// message, nor for it to be stored; its step no longer asks.
    pub fn answer_counts(&self, home: &dyn Home, k: &MessageKey, button: &str, person: &str) -> Option<bool> {
        let waiting = self
            .message_wait(k)
            .and_then(|(key, fi)| self.waiting_step(key, fi));
        if button.starts_with("routine.") {
            return Some(waiting.is_none_or(|(step, _)| step_has_button(&step, button)));
        }
        if waiting.is_none() && self.message_storing(k).is_some() {
            return Some(false);
        }
        let (step, conversation) = waiting?;
        let Do::SendMessage {
            answer_from, mention, ..
        } = &step.what
        else {
            return None;
        };
        if !step_has_button(&step, button) {
            return Some(false);
        }
        let members = home
            .conversation(&conversation)
            .map(|c| c.members)
            .unwrap_or_default();
        Some(counted(home, answer_from.as_deref(), mention.as_ref(), &members).contains(&person.to_owned()))
    }

    /// Chat says what it did with a step's message (`Output::Message`): it
    /// stored it, there was nobody, or it wrote nothing and why. A step
    /// whose message is stored and that waits now waits for the answer,
    /// and the run is saved; one that does not wait ends `sent`.
    pub fn on_message_stored(&mut self, home: &dyn Home, now: i64, k: &MessageKey, stored: Stored) {
        let Some((key, fi)) = self.message_storing(k) else {
            return;
        };
        let Some(Wait::Message {
            wait_until,
            trace,
            nobody,
            ..
        }) = self.wait_mut(key, fi).cloned()
        else {
            return;
        };
        // Written again after a restart: the wait ends when its buttons stop
        // working as stored (else when it was written and the wait's length
        // after), never later from the restart.
        let (stored, wait_until) = match stored {
            Stored::Again { id, at, until } => {
                let first = until.or_else(|| self.step_wait_ms(key, fi).map(|w| at + w));
                (Stored::Stored(id), wait_until.map(|w| first.unwrap_or(w)))
            }
            other => (other, wait_until),
        };
        match stored {
            Stored::Stored(id) => {
                if let Some(run) = self.runs.get_mut(&key) {
                    run.sent.insert(k.step.clone(), k.clone());
                }
                self.trace_note(key, trace, format!("message {id}"));
                match wait_until {
                    Some(until) if until > now => {
                        if let Some(Wait::Message { stored, .. }) = self.wait_mut(key, fi) {
                            *stored = true;
                        }
                        if let Some(Wait::Message { until: u, .. }) = self.wait_mut(key, fi) {
                            *u = until;
                        }
                        self.rearm_run(key, fi);
                        self.mark_at_wait(key);
                        self.keep_now(key);
                    }
                    Some(_) => {
                        self.clear_answer_vars(key, fi);
                        self.trace_end(key, trace, now, "no_answer", None);
                        self.resume(key, fi);
                    }
                    None if nobody => {
                        self.clear_answer_vars(key, fi);
                        self.trace_end(key, trace, now, "nobody", None);
                        self.resume(key, fi);
                    }
                    None => {
                        self.trace_end(key, trace, now, "sent", None);
                        self.resume(key, fi);
                    }
                }
            }
            Stored::Nobody => {
                if let Some(w) = self.wait_mut(key, fi).cloned() {
                    self.pace_back(key, &w);
                }
                self.clear_answer_vars(key, fi);
                self.trace_end(
                    key,
                    trace,
                    now,
                    "nobody",
                    Some("the conversation has no member but the home".into()),
                );
                self.resume(key, fi);
            }
            Stored::Refused { code, why } => {
                // Chat's own reason (`storage_low`, too long) stays in the
                // note after `failed`.
                let why = match code.as_str() {
                    "chat_off" | "not_member" | "limit_reached" | "failed" => format!("{code}: {why}"),
                    _ => format!("failed: {code}: {why}"),
                };
                self.message_failed_waiting(home, now, key, fi, &why);
            }
            // Made a `Stored` above.
            Stored::Again { .. } => {}
        }
        self.pump(home, now);
    }

    /// How long the `send_message` a fiber is at waits for an answer.
    fn step_wait_ms(&self, key: u64, fi: u16) -> Option<i64> {
        let (step, _) = self.runs.get(&key)?.top(fi)?;
        match &step.what {
            Do::SendMessage { wait, .. } => wait
                .as_ref()
                .and_then(doc::Dur::ms)
                .map(|w| w.clamp(0, crate::check::MAX_WAIT_MS)),
            _ => None,
        }
    }

    /// The members of a conversation changed, or the home was taken out of
    /// it: a `send_message` that waits there with nobody left whose answer
    /// counts ends `nobody`.
    pub fn on_conversation_changed(&mut self, home: &dyn Home, now: i64, conversation: &str) {
        self.waits_looked_at(home, now, Some(conversation));
    }

    /// The home's groups of people changed (who is in which, a group made
    /// or removed): a `send_message` that waits anywhere, whose answers
    /// count by a group (`answer_from`, the people mentioned), ends `nobody`
    /// when nobody whose answer counts is still a member.
    pub fn on_people_groups_changed(&mut self, home: &dyn Home, now: i64) {
        self.waits_looked_at(home, now, None);
    }

    /// The `send_message`s that wait in `conversation` (in any, for `None`):
    /// each with nobody left whose answer counts ends `nobody`. At most one
    /// for each fiber of the runs in progress.
    fn waits_looked_at(&mut self, home: &dyn Home, now: i64, conversation: Option<&str>) {
        let waits: Vec<(u64, u16, String)> = self
            .runs
            .iter()
            .flat_map(|(k, r)| {
                r.fibers
                    .iter()
                    .enumerate()
                    .filter_map(move |(fi, f)| match &f.wait {
                        Wait::Message {
                            conversation: c,
                            stored: true,
                            ..
                        } if conversation.is_none_or(|x| x == c) && !f.done => {
                            Some((*k, fi as u16, c.clone()))
                        }
                        _ => None,
                    })
            })
            .collect();
        for (key, fi, conversation) in waits {
            let conversation = conversation.as_str();
            let Some((step, _)) = self.waiting_step(key, fi) else {
                continue;
            };
            let Do::SendMessage {
                answer_from, mention, ..
            } = &step.what
            else {
                continue;
            };
            let members = home
                .conversation(conversation)
                .map(|c| c.members)
                .unwrap_or_default();
            if counted(home, answer_from.as_deref(), mention.as_ref(), &members).is_empty() {
                let trace = self.wait_mut(key, fi).and_then(|w| w.trace());
                self.clear_answer_vars(key, fi);
                self.trace_end(
                    key,
                    trace,
                    now,
                    "nobody",
                    Some("nobody whose answer counts is a member any more".into()),
                );
                self.resume(key, fi);
            }
        }
        self.pump(home, now);
    }

    /// Why a document showed in Rule health for chat lately: `not_member` or
    /// `limit_reached`, and when; until it is saved again.
    pub fn chat_issue_of(&self, kind: DocKind, id: &str) -> Option<(&'static str, i64)> {
        self.docs.get(&(kind, id.to_owned()))?.chat_issue
    }

    pub(super) fn chat_issue(&mut self, kind: DocKind, id: &str, code: &'static str, now: i64) {
        if let Some(e) = self.docs.get_mut(&(kind, id.to_owned())) {
            e.chat_issue = Some((code, now));
        }
    }

    /// Whether a run, going on or among those that ended, took this message
    /// as a wait's answer ([`MAX_TOOK`] of each).
    fn took_before(&self, id: &str) -> bool {
        self.runs.values().any(|r| r.took.iter().any(|t| t == id))
            || self.ended.iter().any(|e| e.took.iter().any(|t| t == id))
    }

    /// Asks the core to keep the runs now (`Output::SaveRuns`,
    /// [`Engine::save_kept_runs`]): a kept run waits, moves on or ended.
    pub(super) fn save_now(&mut self) {
        if !self.replay && !matches!(self.outputs.last(), Some(Output::SaveRuns)) {
            self.push_output(Output::SaveRuns);
        }
    }

    /// A run began to wait for an answer, a notification's or a message's:
    /// it is kept from now on, and the runs are kept now. A dry
    /// run is never kept.
    pub(super) fn keep_now(&mut self, key: u64) {
        let Some(run) = self.runs.get_mut(&key).filter(|r| !r.dry) else {
            return;
        };
        run.kept = true;
        self.save_now();
    }

    /// The fiber whose `send_message` waits for an answer to the message `k`.
    fn message_wait(&self, k: &MessageKey) -> Option<(u64, u16)> {
        self.message_fiber(k, true)
    }

    /// The fiber whose `send_message` waits for chat to store the message `k`.
    fn message_storing(&self, k: &MessageKey) -> Option<(u64, u16)> {
        self.message_fiber(k, false)
    }

    fn message_fiber(&self, k: &MessageKey, stored_: bool) -> Option<(u64, u16)> {
        let key = *self.run_ids.get(&k.run)?;
        let run = self.runs.get(&key)?;
        run.fibers.iter().enumerate().find_map(|(fi, f)| match &f.wait {
            Wait::Message { key: mk, stored, .. } if mk == k && *stored == stored_ && !f.done => {
                Some((key, fi as u16))
            }
            _ => None,
        })
    }

    /// The `send_message` a fiber is at, and the conversation it wrote in.
    fn waiting_step(&self, key: u64, fi: u16) -> Option<(Step, String)> {
        let run = self.runs.get(&key)?;
        let conv = match &run.fibers.get(fi as usize)?.wait {
            Wait::Message { conversation, .. } => conversation.clone(),
            _ => return None,
        };
        Some((run.top(fi)?.0.clone(), conv))
    }

    /// A wait that ends without an answer leaves its variables with none.
    pub(super) fn clear_answer_vars(&mut self, key: u64, fi: u16) {
        let Some((step, _)) = self.waiting_step(key, fi) else {
            return;
        };
        let Do::SendMessage {
            answer_into,
            answered_by_into,
            reply_into,
            ..
        } = &step.what
        else {
            return;
        };
        if let Some(run) = self.runs.get_mut(&key) {
            for v in [answer_into, answered_by_into, reply_into].into_iter().flatten() {
                run.vars.remove(v);
            }
        }
    }

    /// A `send_message` that was waiting for chat wrote nothing: its
    /// `failed` steps run, then `on_failure` applies.
    pub(super) fn message_failed_waiting(&mut self, home: &dyn Home, now: i64, key: u64, fi: u16, why: &str) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(f) = run.fibers.get_mut(fi as usize) else {
            return;
        };
        let w = std::mem::replace(&mut f.wait, Wait::Ready);
        let trace = w.trace();
        // Chat stored nothing for it.
        self.pace_back(key, &w);
        self.disarm(key, fi, &w);
        let Some((step, frame)) = self.runs.get(&key).and_then(|r| r.top(fi)) else {
            return;
        };
        let (step, frame) = (step.clone(), frame.clone());
        if (why.starts_with(NOT_MEMBER) || why.starts_with(LIMIT_REACHED))
            && let Some((kind, id)) = self.runs.get(&key).map(|r| (r.kind, r.doc_id.clone()))
        {
            let code = if why.starts_with(NOT_MEMBER) {
                NOT_MEMBER
            } else {
                LIMIT_REACHED
            };
            self.chat_issue(kind, &id, code, now);
        }
        let flow = self.message_failure(home, now, key, fi, trace, &step, &frame.path, frame.idx, why);
        match flow {
            // The step's place moves on, as a step that ends does.
            Flow::Next => self.resume(key, fi),
            Flow::Pushed => self.ready.push_back((key, fi)),
            Flow::Wait | Flow::Ended => {}
        }
    }

    /// A step's message that chat did not store gives back what it was
    /// counted in the pace of the home's messages.
    fn pace_back(&mut self, key: u64, w: &Wait) {
        let Wait::Message {
            conversation,
            paced: Some(p),
            ..
        } = w
        else {
            return;
        };
        let Some((kind, id)) = self.runs.get(&key).map(|r| (r.kind, r.doc_id.clone())) else {
            return;
        };
        self.pace.give_back(p.at, conversation, (kind, &id), p.everyone);
    }

    /// The mark a run sets: the first time it waits in a wait step.
    pub(super) fn mark_at_wait(&mut self, key: u64) {
        let Some(mark) = self.runs.get(&key).and_then(|r| r.mark.clone()) else {
            return;
        };
        let root = match &mark.root {
            None => key,
            Some(id) => match self.run_ids.get(id) {
                Some(k) => *k,
                None => return,
            },
        };
        self.tell_mark(root);
    }

    /// Puts out the mark of a run that sets one, unless it said so already.
    pub(super) fn tell_mark(&mut self, key: u64) {
        let Some(run) = self.runs.get_mut(&key) else {
            return;
        };
        let Some(mark) = run.mark.as_mut().filter(|m| m.root.is_none()) else {
            return;
        };
        let kind = if mark.not_allowed {
            MarkKind::NotAllowed
        } else {
            MarkKind::Done
        };
        if mark.told == Some(kind) || mark.told == Some(MarkKind::NotAllowed) {
            return;
        }
        mark.told = Some(kind);
        let out = Output::MessageMark {
            message: mark.message.clone(),
            conversation: mark.conversation.clone(),
            mark: kind,
            rule: Some(mark.rule.clone()),
        };
        self.push_output(out);
    }

    /// A command of the run was left out for the person behind it
    /// (`not_allowed`): the mark under the message that started it turns to
    /// "Not allowed", now or when it is told.
    pub(super) fn left_out(&mut self, key: u64) {
        let Some(mark) = self.runs.get(&key).and_then(|r| r.mark.clone()) else {
            return;
        };
        let root = match &mark.root {
            None => Some(key),
            Some(id) => self.run_ids.get(id).copied(),
        };
        if let Some(k) = root {
            self.left_out_root(k);
            return;
        }
        // The run that set it has ended: found among those that ended
        // lately, or else told from this run's copy of it.
        if mark.root.as_deref().is_some_and(|id| self.left_out_ended(id)) {
            return;
        }
        if let Some(r) = self.runs.get_mut(&key)
            && let Some(m) = r.mark.as_mut()
        {
            if m.told == Some(MarkKind::NotAllowed) {
                return;
            }
            m.told = Some(MarkKind::NotAllowed);
        }
        self.push_output(Output::MessageMark {
            message: mark.message,
            conversation: mark.conversation,
            mark: MarkKind::NotAllowed,
            rule: Some(mark.rule),
        });
    }

    /// The run in progress that sets the mark had a command left out.
    fn left_out_root(&mut self, key: u64) {
        let Some(r) = self.runs.get_mut(&key) else { return };
        let told = r.mark.as_ref().and_then(|m| m.told);
        if let Some(m) = r.mark.as_mut() {
            m.not_allowed = true;
        }
        if told.is_some() {
            self.tell_mark(key);
        }
    }

    /// A run that ended lately had a command left out: the mark it set (or
    /// the one the run that ran it set) turns to "Not allowed". False when
    /// the ring of ended runs no longer holds it, or it set no mark.
    fn left_out_ended(&mut self, id: &str) -> bool {
        let Some(mark) = self
            .ended
            .iter()
            .rev()
            .find(|e| e.id == id)
            .and_then(|e| e.mark.clone())
        else {
            return false;
        };
        if let Some(root) = &mark.root {
            // One step to the run that set it, whose own mark has no root.
            return match self.run_ids.get(root).copied() {
                Some(k) => {
                    self.left_out_root(k);
                    true
                }
                None => self.left_out_ended_root(root),
            };
        }
        self.left_out_ended_root(id)
    }

    fn left_out_ended_root(&mut self, id: &str) -> bool {
        let Some(m) = self
            .ended
            .iter_mut()
            .rev()
            .find(|e| e.id == id)
            .and_then(|e| e.mark.as_mut())
            .filter(|m| m.root.is_none())
        else {
            return false;
        };
        if m.told != Some(MarkKind::NotAllowed) {
            m.not_allowed = true;
            m.told = Some(MarkKind::NotAllowed);
            let out = Output::MessageMark {
                message: m.message.clone(),
                conversation: m.conversation.clone(),
                mark: MarkKind::NotAllowed,
                rule: Some(m.rule.clone()),
            };
            self.push_output(out);
        }
        true
    }

    /// The core left out a command of a run (`not_allowed`) that does not
    /// wait for its outcome, so no outcome tells the engine: the mark under
    /// the message that started the run turns to "Not allowed", whether the
    /// run is still in progress or ended lately. `run` is the command's
    /// `cause.parent` as the core got it (with or without
    /// [`PERSON_CAUSE_MARK`]). A command that waits is told through its
    /// outcome (`on_command_outcome` with the evidence `not_allowed`).
    pub fn on_command_left_out(&mut self, home: &dyn Home, now: i64, run: &str) {
        let run = run_of_cause(run);
        match self.run_ids.get(run).copied() {
            Some(k) => self.left_out(k),
            None => {
                self.left_out_ended(run);
            }
        }
        self.pump(home, now);
    }

    /// Runs that waited their turn and are dropped before they start (the
    /// rule was stopped, changed, removed): one that holds the mark under a
    /// message puts out "Home has nothing for this".
    pub(super) fn queued_dropped(&mut self, dropped: impl IntoIterator<Item = super::Queued>) {
        for q in dropped {
            if let Some(m) = q.mark.filter(|m| m.root.is_none() && m.told.is_none()) {
                self.push_output(Output::MessageMark {
                    message: m.message,
                    conversation: m.conversation,
                    mark: MarkKind::Nothing,
                    rule: None,
                });
            }
        }
    }
}

/// Whether a `send_message` has a button with this id.
fn step_has_button(step: &Step, id: &str) -> bool {
    let Do::SendMessage { actions, .. } = &step.what else {
        return false;
    };
    actions.iter().flatten().any(|a| match a {
        ActionDef::Answer { answer, .. } => answer == id,
        ActionDef::Routine { routine, .. } => id.strip_prefix("routine.") == Some(routine.as_str()),
    })
}

/// A kept run's words are gone after a restart: the variables that held
/// them have no value. Gives their names.
pub(super) fn drop_lost_words(vars: &mut BTreeMap<String, Val>) -> Vec<String> {
    let lost: Vec<String> = vars
        .iter()
        .filter(|(_, v)| v.lost_words())
        .map(|(k, _)| k.clone())
        .collect();
    for k in &lost {
        vars.remove(k);
    }
    lost
}

/// What a kept run's trace says after a restart when it held a person's
/// words (`trigger.text`, when `said`, and the variables in `vars`, whose
/// values are taken): it has no value for them. `None` when it held none.
pub(super) fn lost_words_note(said: bool, vars: &mut BTreeMap<String, Val>) -> Option<String> {
    let mut lost = drop_lost_words(vars);
    if said {
        lost.insert(0, "trigger.text".into());
    }
    (!lost.is_empty()).then(|| {
        format!(
            "after the restart it has no value for {}: a person's words are not kept",
            lost.join(", ")
        )
    })
}

/// Adds a note to the trigger's facts, after the one there.
pub(super) fn add_note(facts: &mut Map<String, serde_json::Value>, note: String) {
    let joined = match facts.get("note").and_then(serde_json::Value::as_str) {
        Some(old) => format!("{old}; {note}"),
        None => note,
    };
    facts.insert("note".into(), json!(joined));
}

/// The words a run holds, to keep them out of its notes: the trigger's
/// and every variable's.
pub(super) fn run_words(run: &Run) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |w: &Said| {
        if let Some(t) = w.text()
            && t.chars().count() >= MASKED_FROM
            && !out.iter().any(|o| o == t)
        {
            out.push(t.to_owned());
        }
    };
    if let Some(w) = &run.facts.said {
        add(w);
    }
    for v in run.vars.values() {
        for w in v.words() {
            add(w);
        }
    }
    out
}

/// Words shorter than this are not looked for in a note: what a note says
/// is written with the placeholder in their place already; this only
/// catches words a note took in another way, and a word of a few letters
/// would turn every note that has those letters into placeholders.
const MASKED_FROM: usize = 4;

/// A note with every word the run holds (of at least [`MASKED_FROM`]
/// characters) in the placeholder's place.
pub(super) fn masked(note: String, words: &[String]) -> String {
    let mut note = note;
    for w in words {
        if note.contains(w.as_str()) {
            note = note.replace(w.as_str(), &crate::value::placeholder(w.chars().count()));
        }
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_cause_has_a_person_behind_it_and_names_no_run() {
        let c = lost_cause();
        let parent = c.parent.as_deref().unwrap_or_default();
        assert!(cause_has_person(parent));
        // A run's id is `op_run_` and ten letters or digits (ids::new).
        let run = run_of_cause(parent);
        assert_eq!(run, "op_run_lost");
        assert_ne!(run.len(), "op_run_".len() + 10);
    }

    #[test]
    fn a_window_holds_at_most_its_limit() {
        let mut w = Window::new();
        for i in 0..5 {
            assert!(w.room(i, 100, 5));
            w.take(i);
        }
        assert!(!w.room(50, 100, 5));
        assert_eq!(w.at.len(), 5);
        // What is older than the span leaves.
        assert!(w.room(100, 100, 5));
        assert_eq!(w.at.len(), 4);
    }

    #[test]
    fn a_refused_message_counts_in_no_limit() {
        let mut p = Pace::default();
        assert!(p.message(0, "home", (DocKind::Rule, "r"), true).is_ok());
        // The mention of everyone is refused: the conversation's minute is not used up.
        assert!(p.message(1, "home", (DocKind::Rule, "r"), true).is_err());
        for i in 2..11 {
            assert!(p.message(i, "home", (DocKind::Rule, "r"), false).is_ok(), "{i}");
        }
        let e = p.message(11, "home", (DocKind::Rule, "r"), false).unwrap_err();
        assert!(e.contains("10 messages"), "{e}");
        // Another conversation has its own minute.
        assert!(p.message(12, "cv_a", (DocKind::Rule, "r"), false).is_ok());
    }

    #[test]
    fn the_paced_conversations_are_bounded() {
        let mut p = Pace::default();
        for i in 0..PACED_CONVERSATIONS {
            assert!(
                p.message(0, &format!("cv_{i}"), (DocKind::Rule, &format!("r{i}")), false)
                    .is_ok()
            );
        }
        // Full of conversations whose minute has not passed: refused.
        let e = p.message(1, "cv_more", (DocKind::Rule, "x"), false).unwrap_err();
        assert_eq!(e, "automations wrote too much");
        // A minute later the empty ones make room.
        assert!(p.message(MINUTE, "cv_more", (DocKind::Rule, "x"), false).is_ok());
        assert!(p.conversations.len() <= PACED_CONVERSATIONS);
    }

    #[test]
    fn starts_by_messages_are_paced_by_rule() {
        let mut p = Pace::default();
        for i in 0..20 {
            assert!(p.may_start(i, "r").is_ok());
            p.started(i, "r");
        }
        assert!(p.may_start(30, "r").is_err());
        assert!(p.may_start(30, "other").is_ok());
        assert!(p.may_start(MINUTE, "r").is_ok());
        // Room asked for and not taken counts nothing.
        for i in 0..50 {
            assert!(p.may_start(i, "unused").is_ok());
        }
        // A start counted beyond the limit is not kept.
        p.started(30, "r");
        assert!(p.starts.get("r").is_some_and(|w| w.at.len() <= PACE_STARTS.0));
    }

    #[test]
    fn a_cause_names_its_run_with_the_mark_only_while_a_person_stands_behind_it() {
        assert_eq!(cause_id("op_run_k3m9q2rt7a", true), "op_run_k3m9q2rt7a_p");
        assert_eq!(cause_id("op_run_k3m9q2rt7a", false), "op_run_k3m9q2rt7a");
        assert!(cause_has_person("op_run_k3m9q2rt7a_p"));
        assert!(!cause_has_person("op_run_k3m9q2rt7a"));
        assert!(!cause_has_person("n_k3m9q2rt7a_p"));
        assert_eq!(run_of_cause("op_run_k3m9q2rt7a_p"), "op_run_k3m9q2rt7a");
        assert_eq!(run_of_cause("op_run_k3m9q2rt7a"), "op_run_k3m9q2rt7a");
        assert_eq!(run_of_cause("n_k3m9q2rt7a_p"), "n_k3m9q2rt7a_p");
    }

    #[test]
    fn a_key_reads_back() {
        let k = MessageKey {
            run: "op_run_k3m9q2rt7a".into(),
            step: "ask".into(),
            pass: 12,
        };
        assert_eq!(k.as_text(), "op_run_k3m9q2rt7a/ask/12");
        assert_eq!(MessageKey::parse(&k.as_text()), Some(k));
        assert_eq!(MessageKey::parse("op_run_x/ask"), None);
        assert_eq!(MessageKey::parse("op_run_x/ask/x"), None);
    }
}
