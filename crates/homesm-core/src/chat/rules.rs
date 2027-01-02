//! The rules' side of chat (docs/contracts/rules.md, "Chat", "Causes and
//! loops", "Words stay where they were written"): every
//! place where chat meets the automations leads into this one file. Nothing
//! here blocks: each is called with a request waiting, and [`may_answer`]
//! and [`follow`] on the writer itself.
//!
//! What chat calls here:
//! - [`stored`]: a message on the disk that the home hears, fed to the
//!   engine (`Engine::on_message`) with its writer, whether they were on
//!   the home network, its words without the mention of the home, whether
//!   it has a picture and how long it waited; a reply that a waiting step
//!   takes is taken as the engine says.
//! - [`may_answer`] and [`answered`]: who may press a button of a message of
//!   the home (the engine's `answer_from`, the people mentioned, every
//!   member), and what a press does (ends the step's wait, or runs the
//!   routine with the presser as its person).
//! - [`automations`]: "Who reads this", the automations that listen or
//!   write in a conversation.
//! - [`handled`]: the mark under a message said to the home as a reader
//!   gets it.
//! - [`passing_on_ended`]: a conversation's passing on was turned off.
//! - [`follow`] (on the writer, after every step on a home's chat file) and
//!   [`followed`]: what the rules know of the home's conversations follows
//!   the file ([`Index`]), and the home's rules are checked again when the
//!   home or a saver left one, or passing on changed.
//! - [`switched`]: chat was turned on or off in a home.
//!
//! What the automations call here: the answers of the engine's view of the
//! home ([`conversation`], [`people_group`], [`is_member`]); the step's
//! message of the home ([`message`], through [`write_message`]); the mark
//! under a message ([`mark`]); buttons whose wait ended ([`wait_over`]).
//! A camera's picture goes with the step's message in its
//! draft (`HomeDraft::still`), and the still follows it as a change of the
//! message (`super::pictures`). Buttons whose run no longer waits are
//! settled as no longer asked when one is pressed ([`may_answer`]'s
//! [`Press::NoLongerAsked`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use homesm_rules::{
    self as rules, DocKind, HomeHears, MarkKind, MessageIn, MessageKey, MessagePart, MessageValue,
};
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::core::{Core, lock};
use crate::db::ChatFile;
use crate::model::{Model, Right};

use super::members::{self, Want};
use super::message::{self, Row};
use super::store;
use super::sync::Changed;
use super::todo::Handed;
use super::write::HomeDraft;

/// What a message's work (`todo`) holds for the rules' side beside `rules`:
/// that its writer was on the home network when they wrote it, decided as
/// the access check decides it for the request that wrote it.
pub const AT_HOME: &str = "at_home";
/// What a message's work holds of the home's message it replies to: that
/// message's key (`<run>/<step>/<pass>`), so that a waiting step takes the
/// reply after a restart too.
pub const REPLY: &str = "reply_key";
/// What a message's work holds when it is said to the home: it mentions
/// the home, or replies to one of the home's messages, however old that
/// message is (its key goes after 8 days, the reply still counts).
pub const SAID: &str = "said_to_home";
/// Conversations the index holds: a home's chat file holds at most this many.
pub const MAX_CONVERSATIONS: usize = super::conversations::MAX_CONVERSATIONS;
/// Documents that use chat, kept for "Who reads this": a home's documents.
pub const MAX_USES: usize = crate::automation::MAX_DOCUMENTS;
/// Documents "Who reads this" names, as the contract bounds the list.
pub const MAX_NAMED: usize = 100;

// ------------------------------------------------------------------ the index

/// What the rules know of a home's chat while it is on (`Live::rules`): the
/// conversations the home is in, as the chat file was last worked out, and
/// the documents that use chat. The engine's view of the home answers from
/// it under the model's lock; nothing of a message is in it.
#[derive(Debug, Default)]
pub struct Index {
    /// The epoch of the chat file the conversations were read from; `None`
    /// until they were (or after a read failed, so that the next step reads
    /// them all again).
    epoch: Option<String>,
    /// The conversations the home is in, by the id a rule names them by:
    /// `home` for Family, else the `cv_` id; at most [`MAX_CONVERSATIONS`].
    convs: BTreeMap<String, Conv>,
    /// The home's documents that use chat, at most [`MAX_USES`].
    uses: Vec<Use>,
    /// The home's rules, routines and scenes, by which a message links them
    /// (chat/things.rs); an assistant's drafts are not among them until a
    /// person approves them.
    documents: Documents,
}

/// The home's rules, routines and scenes by what they are and their ids.
pub type Documents = BTreeMap<(DocKind, String), Named>;

/// A document as a message that links it says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    /// A rule's: whether it is on and not archived.
    pub on: bool,
}

/// A conversation the home is in, as rules need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conv {
    /// Its id in the chat file.
    pub cv: String,
    /// Its name, for the check's messages.
    pub name: String,
    pub hears: HomeHears,
    pub pass_on: bool,
    /// The people in it now, as the file was last worked out: at most a
    /// conversation's 100 people.
    pub members: Vec<String>,
}

/// A document that uses chat, for "Who reads this" and Rule health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub kind: DocKind,
    pub id: String,
    pub name: String,
    /// Who last saved it.
    pub saver: Option<String>,
    /// The conversations its `message` triggers and `wait_for`s name.
    pub listens: Vec<String>,
    /// The conversations its `send_message`s name.
    pub writes: Vec<String>,
    /// A `message` trigger in `any`: every conversation its saver is in.
    pub any: bool,
    /// A `send_message` to `reply`: wherever its triggers hear.
    pub reply: bool,
}

fn index<'a>(m: &'a Model, home: &str) -> Option<&'a Index> {
    m.chat.homes.get(home)?.live.as_ref().map(|l| &l.rules)
}

fn index_mut<'a>(m: &'a mut Model, home: &str) -> Option<&'a mut Index> {
    m.chat.homes.get_mut(home)?.live.as_mut().map(|l| &mut l.rules)
}

/// The id a rule names a conversation by: `home` for Family.
fn rule_id(l: &store::Loaded) -> String {
    if l.conv.kind == store::FAMILY {
        store::HOME.to_owned()
    } else {
        l.conv.id.clone()
    }
}

/// A conversation as the index keeps it, when the home is in it.
fn conv_of(l: &store::Loaded) -> Option<Conv> {
    if !l.has(store::HOME, store::HOME) {
        return None;
    }
    let name = match (&l.conv.name, l.conv.kind == store::FAMILY) {
        (Some(n), _) => n.clone(),
        (None, true) => "Family".to_owned(),
        (None, false) => l.conv.id.clone(),
    };
    Some(Conv {
        cv: l.conv.id.clone(),
        name,
        hears: if l.conv.home_hears == "everything" {
            HomeHears::Everything
        } else {
            HomeHears::Mentions
        },
        pass_on: l.conv.pass_on,
        members: l
            .people()
            .take(members::MAX_PEOPLE)
            .map(|m| m.id.clone())
            .collect(),
    })
}

/// What following the file found: whether the home's rules are to be
/// checked again (the home joined or left a conversation, its members or
/// passing on changed), and the conversations whose members changed, where
/// a step waiting for an answer may now have nobody whose answer counts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Followed {
    pub recheck: bool,
    pub members: Vec<String>,
}

impl Followed {
    /// What two followings found together.
    pub fn and(mut self, other: Followed) -> Followed {
        self.recheck |= other.recheck;
        for c in other.members {
            if !self.members.contains(&c) {
                self.members.push(c);
            }
        }
        self
    }
}

/// A conversation read from the file: its id there, and how the index keeps
/// it when the home is in it (by the id a rule names it by).
type Read = (String, Option<(String, Conv)>);

/// On the writer, after a step on a home's chat file: what the rules know
/// of its conversations follows the file in the order the writer wrote it.
/// All of them are read when the file is another than the one they were
/// read from (opened the first time since chat was turned on or the core
/// started, made anew, restored), else only those the step changed
/// (`touched`). Nothing while chat is off.
pub fn follow(core: &Core, home: &str, file: &ChatFile, touched: &BTreeSet<String>) -> Followed {
    let known = match index(&lock(&core.model), home) {
        Some(i) => i.epoch.clone(),
        None => return Followed::default(),
    };
    let full = known.as_deref() != Some(file.epoch.as_str());
    if !full && touched.is_empty() {
        return Followed::default();
    }
    let read = (|| -> Result<Vec<Read>, String> {
        let ids: Vec<String> = if full {
            store::all(&file.conn)?.into_iter().map(|c| c.id).collect()
        } else {
            touched.iter().cloned().collect()
        };
        let mut out = Vec::with_capacity(ids.len().min(MAX_CONVERSATIONS));
        for cv in ids.into_iter().take(MAX_CONVERSATIONS) {
            let found = store::load(&file.conn, &cv)?.and_then(|l| conv_of(&l).map(|c| (rule_id(&l), c)));
            out.push((cv, found));
        }
        Ok(out)
    })();
    let mut m = lock(&core.model);
    let Some(idx) = index_mut(&mut m, home) else {
        return Followed::default();
    };
    let read = match read {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("chat: the rules' view of {home}'s conversations is read again: {e}");
            idx.epoch = None;
            return Followed::default();
        }
    };
    let before = std::mem::take(&mut idx.convs);
    let mut after = if full { BTreeMap::new() } else { before.clone() };
    for (cv, found) in read {
        after.retain(|_, c| c.cv != cv);
        if let Some((id, c)) = found
            && after.len() < MAX_CONVERSATIONS
        {
            after.insert(id, c);
        }
    }
    let f = differences(&before, &after);
    idx.convs = after;
    idx.epoch = Some(file.epoch.clone());
    f
}

/// What changed between two states of the index's conversations.
fn differences(before: &BTreeMap<String, Conv>, after: &BTreeMap<String, Conv>) -> Followed {
    let mut f = Followed::default();
    for id in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        match (before.get(id), after.get(id)) {
            (Some(a), Some(b)) => {
                if a.members != b.members {
                    f.recheck = true;
                    f.members.push(id.clone());
                }
                if a.pass_on != b.pass_on || a.hears != b.hears {
                    f.recheck = true;
                }
            }
            (None, None) => {}
            // The home joined or left it.
            (Some(_), None) | (None, Some(_)) => {
                f.recheck = true;
                f.members.push(id.clone());
            }
        }
    }
    f
}

/// After a step on the file: the engine checks the home's documents again
/// and ends the waits that have nobody whose answer counts any more, when
/// [`follow`] found such a change. On the runtime, never on the writer.
pub fn followed(core: &Arc<Core>, home: &str, f: Followed) {
    if f.recheck || !f.members.is_empty() {
        crate::automation::chat_changed(core, home, &f.members, f.recheck);
    }
}

/// Chat was turned on or off in a home: its documents are
/// checked again, and "Who reads this" learns which of them use chat.
pub fn switched(core: &Arc<Core>, home: &str) {
    crate::automation::chat_changed(core, home, &[], true);
    crate::automation::chat_documents(core, home);
}

/// At start, before the documents are loaded: what the rules
/// know of the conversations of every home with chat on is read from its
/// file, so that no document shows `not_member` in the first moments after
/// a start. A home whose file cannot be read is read at its next step.
pub async fn read_at_start(core: &Arc<Core>) {
    if core.demo_without_chat() {
        return;
    }
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.chat
            .homes
            .iter()
            .filter(|(_, h)| h.settings.on)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for home in homes {
        if let Err(e) = members::on_file(core, &home, Want::WhileOn, |_| Ok(Ok(()))).await {
            tracing::warn!(
                "chat: what the rules know of {home}'s conversations is read at its next step: {}",
                e.message
            );
        }
    }
}

/// At start, once the drafts are known: the documents of every home with
/// chat on that use it, the drafts left out ("Who reads this", Rule
/// health).
pub fn documents_at_start(core: &Core) {
    let homes: Vec<String> = {
        let m = lock(&core.model);
        m.chat
            .homes
            .iter()
            .filter(|(_, h)| h.settings.on)
            .map(|(id, _)| id.clone())
            .collect()
    };
    for home in homes {
        crate::automation::chat_documents(core, &home);
    }
}

/// The home's documents, and those that use chat, as "Who reads this" and
/// Rule health read them; nothing is kept while chat is off.
pub fn set_documents(m: &mut Model, home: &str, documents: Documents, mut uses: Vec<Use>) {
    if let Some(idx) = index_mut(m, home) {
        uses.truncate(MAX_USES);
        idx.uses = uses;
        idx.documents = documents;
    }
}

/// A rule, a routine or a scene of the home as it is now.
pub fn document<'a>(m: &'a Model, home: &str, kind: DocKind, id: &str) -> Option<&'a Named> {
    index(m, home)?.documents.get(&(kind, id.to_owned()))
}

/// Where a document uses chat (`listens`, `writes`, `any`, `reply`), from
/// the document as written; `None` when it does not.
pub fn uses_of(doc: &Json) -> Option<(Vec<String>, Vec<String>, bool, bool)> {
    let mut u = (Vec::new(), Vec::new(), false, false);
    fn walk(v: &Json, u: &mut (Vec<String>, Vec<String>, bool, bool)) {
        match v {
            Json::Object(o) => {
                let s = |k: &str| o.get(k).and_then(Json::as_str);
                if s("kind") == Some("message")
                    && let Some(c) = s("in")
                {
                    if c == "any" {
                        u.2 = true;
                    } else if !u.0.iter().any(|x| x == c) {
                        u.0.push(c.to_owned());
                    }
                }
                if s("do") == Some("send_message")
                    && let Some(c) = s("to")
                {
                    if c == "reply" {
                        u.3 = true;
                    } else if !u.1.iter().any(|x| x == c) {
                        u.1.push(c.to_owned());
                    }
                }
                o.values().for_each(|x| walk(x, u));
            }
            Json::Array(a) => a.iter().for_each(|x| walk(x, u)),
            _ => {}
        }
    }
    walk(doc, &mut u);
    (!u.0.is_empty() || !u.1.is_empty() || u.2 || u.3).then_some(u)
}

/// Whether a person may see rules: who may change the home's automations
/// (an administrator, or `configure` for the home). They read the rule's
/// name under a message and "Who reads this" by name; others how many.
pub fn sees_rules(m: &Model, home: &str, person: &str) -> bool {
    m.people
        .get(person)
        .and_then(|p| crate::building::rights_in(m, p, home))
        .is_some_and(|r| r.is_admin() || r.home >= Right::Configure)
}

/// The documents that listen or write in one conversation of the index.
fn using<'a>(idx: &'a Index, id: &str) -> Vec<&'a Use> {
    let Some(c) = idx.convs.get(id) else {
        return Vec::new();
    };
    idx.uses
        .iter()
        .filter(|u| {
            let saver_in = u.saver.as_ref().is_some_and(|s| c.members.contains(s));
            let hears = u.listens.iter().any(|x| x == id) || (u.any && saver_in);
            hears || u.writes.iter().any(|x| x == id) || (u.reply && hears)
        })
        .collect()
}

/// "Who reads this" (`ChatConversation.automations`): the automations that
/// listen or write in a conversation, by name (`documents`) for a reader
/// who may see rules, else only how many. Called under the model's lock for
/// every header answered.
pub fn automations(m: &Model, home: &str, cv: &str, reader: &str) -> Json {
    let Some(idx) = index(m, home) else {
        return json!({ "count": 0 });
    };
    let Some(id) = idx.convs.iter().find(|(_, c)| c.cv == cv).map(|(k, _)| k.clone()) else {
        return json!({ "count": 0 });
    };
    let docs = using(idx, &id);
    let mut v = json!({ "count": docs.len() });
    if sees_rules(m, home, reader) {
        v["documents"] = Json::Array(
            docs.iter()
                .take(MAX_NAMED)
                .map(|u| json!({ "type": u.kind.plural(), "id": u.id, "name": u.name }))
                .collect(),
        );
    }
    v
}

/// Whether the person who last saved a document is out of a conversation it
/// names or may start from (`any` is only theirs): Rule health's
/// `not_member`, until a member saves it again.
pub fn saver_out(m: &Model, home: &str, kind: DocKind, id: &str) -> bool {
    let Some(idx) = index(m, home) else {
        return false;
    };
    let Some(u) = idx.uses.iter().find(|u| u.kind == kind && u.id == id) else {
        return false;
    };
    let named = u.listens.iter().chain(u.writes.iter());
    named.into_iter().any(|c| {
        u.saver
            .as_ref()
            .is_none_or(|s| idx.convs.get(c).is_some_and(|x| !x.members.contains(s)))
    })
}

// ------------------------------------------------------------------ traces

/// A run's traces as a reader reads them (docs/contracts/rules.md,
/// "Traces"): a message in a conversation the reader is not a member of
/// now, the one that started the run or one a step of it waited for, keeps
/// none of its facts: they are `{ "hidden": true }` (the trigger's keep
/// when it fired, `at`), so no writer, no conversation, no count of
/// characters and no result of a comparison that read the words beyond
/// whether the condition held and which branch ran, which the
/// run's outcome shows anyway: the condition of such a run keeps its result
/// and leaves out the values it read, and each step keeps its result. The
/// note of a `send_message` that writes in a conversation the reader is not
/// in (its name, its message, who answered or replied) and, in a run that
/// holds a message they may not see, every note that counts a person's
/// words are `{"hidden":true}` too. A `send_message` is judged by the
/// conversation its step recorded (`conversation`), which goes
/// from the step when it is hidden; one of a trace written before steps
/// recorded it, which the document names a `send_message`, is hidden from
/// every reader, unless it wrote nowhere (`no_message`, whose note says so
/// to every reader). `reader` is `None` for a token or an AI connection,
/// which is a member of no conversation; `doc` is the document the traces
/// are of. Membership is the rules' view of chat ([`is_member`]): with chat
/// off, of none.
pub fn hide_traces(m: &Model, home: &str, reader: Option<&str>, doc: Option<&Json>, traces: &mut Json) {
    let member = |c: &str| reader.is_some_and(|r| is_member(m, home, c, r));
    let Some(list) = traces.as_array_mut() else {
        return;
    };
    for t in list {
        // The message that started the run, as the trigger's facts name it.
        let started = t["trigger"]["facts"]["conversation"].as_str().map(str::to_owned);
        let started_hidden = started.as_deref().is_some_and(|c| !member(c));
        if started_hidden {
            if let Some(facts) = t
                .get_mut("trigger")
                .and_then(|x| x.get_mut("facts"))
                .and_then(Json::as_object_mut)
            {
                facts.retain(|k, _| k == "at");
                facts.insert("hidden".into(), json!(true));
            }
            if let Some(c) = t.get_mut("condition").and_then(Json::as_object_mut) {
                c.remove("values");
            }
        }
        let Some(steps) = t.get_mut("steps").and_then(Json::as_array_mut) else {
            continue;
        };
        // Whether the run holds a message the reader may not see: then no
        // note of it says the words' count of characters.
        let mut held_hidden = started_hidden;
        for s in steps.iter_mut() {
            // A `wait_for` of a message: its facts are its note, or the
            // note's last part after what the step noted before ("; ").
            let facts_of = |p: &str| {
                serde_json::from_str::<Json>(p)
                    .ok()
                    .and_then(|n| n.get("conversation").and_then(Json::as_str).map(str::to_owned))
            };
            let note = s.get("note").and_then(Json::as_str);
            let waited = note.and_then(|n| facts_of(n).or_else(|| n.rsplit("; ").next().and_then(facts_of)));
            // A `send_message` notes the conversation it writes in by its
            // name, its message there, and who answered or replied ("writing
            // in Trip; message m_…; replied by …"), and records where it
            // writes on its step: `to: reply` in the conversation of the
            // message that started the run, in a run no message started
            // nowhere (`no_message`).
            let recorded = s.get("conversation").and_then(Json::as_str).map(str::to_owned);
            let unrecorded = recorded.is_none()
                && s["result"].as_str() != Some(NO_MESSAGE)
                && s["id"].as_str().is_some_and(|id| sends_message(doc, id));
            let hide = match (waited, recorded) {
                (Some(c), _) | (None, Some(c)) => !member(&c),
                (None, None) => unrecorded,
            };
            held_hidden |= hide;
            if hide && let Some(o) = s.as_object_mut() {
                if o.contains_key("note") {
                    o.insert("note".into(), json!(json!({ "hidden": true }).to_string()));
                }
                o.remove("conversation");
            }
        }
        if held_hidden {
            let words = homesm_rules::words_placeholder(0);
            let prefix = words.split(',').next().unwrap_or("‹message");
            for s in steps.iter_mut() {
                if s.get("note")
                    .and_then(Json::as_str)
                    .is_some_and(|n| n.contains(prefix))
                    && let Some(o) = s.as_object_mut()
                {
                    o.insert("note".into(), json!(json!({ "hidden": true }).to_string()));
                }
            }
        }
    }
}

/// The result of a `send_message` that wrote nowhere: a `to: reply` in a
/// run no message started (docs/contracts/rules.md, "Traces").
const NO_MESSAGE: &str = "no_message";

/// Whether a document has a `send_message` step with this id.
fn sends_message(doc: Option<&Json>, id: &str) -> bool {
    fn walk(v: &Json, id: &str) -> bool {
        match v {
            Json::Object(o) => {
                (o.get("id").and_then(Json::as_str) == Some(id)
                    && o.get("do").and_then(Json::as_str) == Some("send_message"))
                    || o.values().any(|x| walk(x, id))
            }
            Json::Array(a) => a.iter().any(|x| walk(x, id)),
            _ => false,
        }
    }
    doc.is_some_and(|d| walk(d, id))
}

// ------------------------------------------------------------------ the engine's view

/// A conversation of chat the home is in, as the engine asks for it
/// (`Home::conversation`): `home` for Family, else a `cv_` id; `None` while
/// chat is off and for a conversation the home is not in.
pub fn conversation(m: &Model, home: &str, id: &str) -> Option<rules::ConversationInfo> {
    if !m.chat.on(home) {
        return None;
    }
    let c = index(m, home)?.convs.get(id)?;
    Some(rules::ConversationInfo {
        id: id.to_owned(),
        name: c.name.clone(),
        hears: c.hears,
        pass_on: c.pass_on,
        members: c.members.clone(),
    })
}

/// Whether a person is in a conversation the home is in now.
pub fn is_member(m: &Model, home: &str, id: &str, person: &str) -> bool {
    index(m, home)
        .and_then(|i| i.convs.get(id))
        .is_some_and(|c| c.members.iter().any(|p| p == person))
}

/// A group of people of the home and its people now, the groups inside it
/// included, each once (`Home::people_group`); with chat off too.
pub fn people_group(m: &Model, home: &str, id: &str) -> Option<rules::PeopleGroup> {
    let scope = crate::groups::scope(m, home);
    let g = m.groups.by_id.get(id).filter(|g| g.home == scope)?;
    let of_home = |p: &str| !m.building.on || m.building.membership(home, p).is_some();
    let mut people: Vec<String> = m
        .groups
        .everyone_in(id)
        .into_iter()
        .filter(|p| m.people.contains_key(p) && of_home(p))
        .collect();
    people.sort();
    people.dedup();
    Some(rules::PeopleGroup {
        id: g.id.clone(),
        name: g
            .name
            .clone()
            .or_else(|| g.preset.map(|p| p.as_str().to_owned()))
            .unwrap_or_else(|| g.id.clone()),
        people,
    })
}

// ------------------------------------------------------------------ messages to the engine

/// A new message's work, which the home hears, with what the rules' side
/// needs of the request that wrote it: whether the writer was on the home
/// network, whether it is said to the home (`said`: it mentions the home or
/// replies to one of its messages), and the key of the home's message it
/// replies to.
pub fn work(todo: &mut Json, at_home: bool, said: bool, reply_key: Option<&str>) {
    if at_home {
        todo[AT_HOME] = json!(true);
    }
    if said {
        todo[SAID] = json!(true);
    }
    if let Some(k) = reply_key {
        todo[REPLY] = json!(k);
    }
}

/// A message's work for the automations, handed over (`todo::give`) once it
/// is on the disk and before its `todo` is cleared. A person's message the
/// home hears (said to it, or the home hears everything there, and not
/// written at a wall panel: `Handed::home_hears`) goes to the engine, which
/// starts rules, ends a `wait_for` or takes it as a waiting step's reply,
/// and says the mark under it. Every other message, the home's own among
/// them, starts nothing. Returns at once; it does not wait for the writer.
pub fn stored(core: &Arc<Core>, home: &str, h: &Handed) {
    if !h.home_hears() || h.row.author_kind != store::PERSON {
        return;
    }
    let Some(writer) = h.row.author_id.clone() else {
        return;
    };
    let m = message_in(core, home, h, writer);
    crate::automation::message(core, home, &m);
}

/// A stored message as the engine reads it: its words without the mention
/// of the home, as its writer reads them, and without the things of the
/// home it links: a rule may pass its words on to people who do not see
/// them.
fn message_in(core: &Core, home: &str, h: &Handed, writer: String) -> MessageIn {
    let parts = h.row.parts.clone().unwrap_or_else(|| json!([]));
    let list = parts.as_array().map(Vec::as_slice).unwrap_or_default();
    let to_home = list.iter().any(|p| p["kind"] == json!(store::HOME));
    let without = Json::Array(
        list.iter()
            .filter(|p| p["kind"] != json!(store::HOME) && !super::things::is_ref(p))
            .cloned()
            .collect(),
    );
    let text = {
        let mut m = lock(&core.model);
        let r = super::roster::get(&mut m, home);
        super::body::words(&m, &r, home, &writer, &without)
    };
    let reply_to = h
        .todo
        .get(REPLY)
        .and_then(Json::as_str)
        .and_then(MessageKey::parse);
    MessageIn {
        id: h.id.clone(),
        conversation: if h.loaded.conv.kind == store::FAMILY {
            store::HOME.to_owned()
        } else {
            h.conversation.clone()
        },
        writer: Some(writer),
        at_home: h.todo.get(AT_HOME) == Some(&json!(true)),
        text: text.trim().to_owned(),
        picture: h.row.attachment.is_some(),
        said_to_home: to_home || reply_to.is_some() || h.todo.get(SAID) == Some(&json!(true)),
        at_panel: h.row.via.is_some(),
        waited_ms: h.row.written.map_or(0, |w| (h.row.at - w).max(0)),
        reply_to,
    }
}

// ------------------------------------------------------------------ buttons

/// What a press of a message's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// It counts: stored, and taken by the step or the routine.
    Counts,
    /// From someone whose answer does not count, or a routine's button the
    /// waiting step does not have: `403 forbidden`, and the wait goes on.
    Refused,
    /// Its step no longer waits, or its run did not survive a restart:
    /// `409 conflict`, and the message's buttons are settled as no longer
    /// asked then and there.
    NoLongerAsked,
}

/// Whether a person's press of a message's button counts: a routine's
/// button for any member (the routine judges them as its person), an
/// answer while its step waits and from someone whose answer counts
/// (`answer_from`, else the people mentioned, else every member; the
/// engine decides). Called on the writer inside the step that stores the
/// answer: it reads only what the core holds in memory. A message of the
/// home that no step wrote (it has no step's key) has nothing waiting for
/// it, and every member's press counts, as in chat without automations.
/// An answer to a message whose step the engine no longer has waiting
/// (nor storing its message) is no longer asked.
pub fn may_answer(core: &Arc<Core>, home: &str, _cv: &str, row: &Row, person: &str, button: &str) -> Press {
    let Some(k) = row.key.as_deref().and_then(MessageKey::parse) else {
        return Press::Counts;
    };
    match crate::automation::answer_counts(core, home, &k, button, person) {
        Some(true) => Press::Counts,
        Some(false) => Press::Refused,
        // A routine's button counts for any member whatever waits; a home
        // without documents has none to run, which its run then says.
        None if button.starts_with("routine.") => Press::Counts,
        None => Press::NoLongerAsked,
    }
}

/// A person's press of a button is stored: the rules' side ends the wait it
/// answers (`Engine::on_message_answer`), with that person, and whether
/// they were on the home network as the request that pressed it was,
/// as the run's person from then on; a routine's button runs the
/// routine with them as its person and ends no wait. Called after
/// the step is on the disk, once for each person and message.
pub fn answered(
    core: &Arc<Core>,
    home: &str,
    _cv: &str,
    row: &Row,
    person: &str,
    button: &str,
    at_home: bool,
) {
    let Some(k) = row.key.as_deref().and_then(MessageKey::parse) else {
        return;
    };
    let by = rules::Answerer {
        person: person.to_owned(),
        at_home,
    };
    crate::automation::message_answer(core, home, &k, button, &by);
}

/// Passing on was turned off in a conversation, after the change is on the
/// disk: the home's rules are checked again, and a rule that
/// passes words on from it does not run while it fails that check.
pub fn passing_on_ended(core: &Arc<Core>, home: &str, _cv: &str) {
    crate::automation::chat_changed(core, home, &[], true);
}

// ------------------------------------------------------------------ what the engine asks for

/// The parts of a step's message as chat stores them (`ChatPart` without
/// `alt`): words as text, a person as their name, which alerts nobody, a
/// value as a value.
pub fn stored_parts(parts: &[MessagePart]) -> Json {
    Json::Array(
        parts
            .iter()
            .map(|p| match p {
                MessagePart::Text(t) => json!({ "kind": "text", "text": t }),
                MessagePart::Words(w) => json!({ "kind": "text", "text": w.0 }),
                MessagePart::Person { name, .. } => json!({ "kind": "text", "text": name }),
                MessagePart::Value(v) => json!({ "kind": "value", "value": value_of(v) }),
            })
            .collect(),
    )
}

/// A value of a message as `ChatValue`.
fn value_of(v: &MessageValue) -> Json {
    match v {
        MessageValue::Number { number, unit } => match unit {
            Some(u) => json!({ "number": number, "unit": u }),
            None => json!({ "number": number }),
        },
        MessageValue::Duration(ms) => json!({ "duration": homesm_base::time::format_duration(*ms) }),
        MessageValue::Instant(ms) => json!({ "instant": homesm_base::time::format_rfc3339(*ms) }),
        MessageValue::Time(s) => {
            let s = s % 86_400;
            json!({ "time": format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) })
        }
        MessageValue::Option {
            option,
            capability,
            field,
        } => {
            let mut o = json!({ "option": option });
            if let Some(c) = capability {
                o["capability"] = json!(c);
            }
            if let Some(f) = field {
                o["field"] = json!(f);
            }
            o
        }
    }
}

/// A step's message of the home (`homesm_rules::Output::Message`): written
/// through [`write_message`] (within its `store_by`, never after), and what
/// chat did with it told to the engine (`Engine::on_message_stored`):
/// stored, nobody, or refused with chat's own code. A camera's picture
/// is handed over in the draft itself (`HomeDraft::still`,
/// made by `super::pictures::still` with the run's cause): the message is
/// stored with its attachment `coming`, and the still follows as a change
/// of it with its own number, or `no_answer` within 11 s.
pub async fn message(core: Arc<Core>, home: String, d: HomeDraft) {
    let key = d.key.clone();
    let stored = write_message(&core, &home, d, homesm_base::time::now_ms()).await;
    crate::automation::message_stored(&core, &home, &key, stored);
}

/// A step's message of the home (`homesm_rules::Output::Message`), written
/// as chat writes every message: through the home's queue, acknowledged
/// once on the disk, its work handed over after. The engine's
/// `MessageKey` is its key: the same key answers the message stored
/// before. Answers what the engine is told (`Engine::on_message_stored`):
/// `Stored` with the message's id, `Nobody` when the conversation has no
/// member but the home, or `Refused` with chat's own code (`chat_off`,
/// `not_member`, `limit_reached` for the installation's pace, `failed`
/// with why: beyond a message's sizes, `storage_low`, or after
/// `HomeDraft::store_by`, when nothing is written). The parts come in the
/// form they are stored in; `now` is the clock the caller read.
pub async fn write_message(core: &Arc<Core>, home: &str, d: HomeDraft, now: i64) -> homesm_rules::Stored {
    super::write::home_message(core, home, d, now).await
}

/// Whether chat is on in the home, so that what the automations put out may
/// reach its file: while it is off no chat file is open, and a wait that
/// ends then (its run stopped, its time run out) or a mark that comes late
/// leaves the file as it is.
fn on(core: &Core, home: &str) -> bool {
    !core.demo_without_chat() && lock(&core.model).chat.on(home)
}

/// A conversation as a rule names it, in the file: Family for `home`.
fn file_cv(conn: &rusqlite::Connection, conversation: &str) -> Result<Option<String>, String> {
    if conversation == store::HOME {
        store::family(conn)
    } else {
        Ok(Some(conversation.to_owned()))
    }
}

/// The mark under a message said to the home (`Output::MessageMark`):
/// `handled` on the message, a change of it with its own number. It
/// names the rule by its id and its name as they were, for readers who may
/// see rules; it holds no words, alerts nobody and starts nothing. Nothing
/// for a message that went.
pub async fn mark(
    core: Arc<Core>,
    home: String,
    message: String,
    conversation: String,
    kind: MarkKind,
    rule: Option<(String, String)>,
) {
    let Some(place) = super::ids::place_of(&message) else {
        return;
    };
    if !on(&core, &home) {
        return;
    }
    let mut h = json!({ "as": kind.as_str() });
    if let Some((id, name)) = &rule {
        h["rule"] = json!(id);
        h["name"] = json!(name);
    }
    let r = members::on_file(&core, &home, Want::WhileOn, move |on| {
        let Some(cv) = file_cv(&on.file.conn, &conversation)? else {
            return Ok(Ok(()));
        };
        let Some(row) = message::at_place(&on.file.conn, &cv, place)?.filter(|r| r.id == message) else {
            return Ok(Ok(()));
        };
        if row.author_kind != store::PERSON || row.is_removed() || row.handled.as_ref() == Some(&h) {
            return Ok(Ok(()));
        }
        // "Not allowed" is the last word: no mark follows it, so one that
        // arrives after it (marks are set by tasks of their own, whose
        // order the writer does not promise) changes nothing.
        if !replaces(row.handled.as_ref()) {
            return Ok(Ok(()));
        }
        let n = members::step(&mut *on.file, &cv, |conn, held| {
            message::set_json(conn, &cv, place, "handled", Some(&h))?;
            message::touch(conn, held, &cv, place).map(Ok)
        })?;
        if let Ok(n) = n {
            on.notes.messages.push(Changed {
                conversation: cv,
                seq: n,
                place,
                only: None,
            });
        }
        Ok(Ok(()))
    })
    .await;
    if let Err(e) = r {
        tracing::warn!(
            "chat: the mark under a message of {home} was not set: {}",
            e.message
        );
    }
}

/// Whether a new mark may take the place of the one stored: anything but
/// "Not allowed", which a run that left a command out sets last
/// (docs/contracts/rules.md, "The mark under a message said to the home").
fn replaces(stored: Option<&Json>) -> bool {
    stored.and_then(|h| h.get("as")).and_then(Json::as_str) != Some(MarkKind::NotAllowed.as_str())
}

/// The mark under a message as a reader gets it (`ChatMessage.handled`):
/// the rule's name with `done` only for a reader who may see rules.
pub fn handled(m: &Model, home: &str, reader: &str, h: &Json) -> Json {
    let kind = h.get("as").cloned().unwrap_or_else(|| json!("nothing"));
    let mut v = json!({ "as": kind });
    if handled_seen(m, home, reader, h) == Some(true)
        && let Some(name) = h.get("name").and_then(Json::as_str)
    {
        v["rule"] = json!(name);
    }
    v
}

/// What of [`handled`] depends on its reader: for a rule's handling that
/// names the rule, whether they see rules; none otherwise.
pub fn handled_seen(m: &Model, home: &str, reader: &str, h: &Json) -> Option<bool> {
    let named = h.get("as") == Some(&json!("done")) && h.get("name").and_then(Json::as_str).is_some();
    named.then(|| sees_rules(m, home, reader))
}

/// Waits of a home's rules that ended while chat was off whose buttons wait
/// to be settled (`state::Home::ended_off`): at most the 200 runs a home's
/// engine has at once, since no message's wait begins while chat is off.
/// Beyond it the oldest are left to be settled when pressed (409).
pub const MAX_ENDED_OFF: usize = 200;

/// A step no longer waits for an answer to its message
/// (`Output::MessageWaitOver`): its buttons that answer go, a change of the
/// message with its own number; its routine's buttons stay, working 7 days
/// from the message as on a message nothing waits for. While chat is off
/// nothing is written and no file opens: the key is kept, and its buttons
/// are settled the next time the file is used with chat on
/// ([`settle_ended_off`]).
pub async fn wait_over(core: Arc<Core>, home: String, key: MessageKey) {
    let text = key.as_text();
    if !on(&core, &home) {
        ended_off(&core, &home, text);
        return;
    }
    // Only once the run is on the disk as it went on: until then a power cut
    // brings its wait back, whose buttons must still work. Left as they are,
    // they are settled when one is pressed.
    if let Err(e) = crate::automation::runs_kept(&core, &home).await {
        tracing::warn!("chat: the buttons of a message of {home} were not settled: {e}");
        return;
    }
    let t2 = text.clone();
    let r = members::on_file(&core, &home, Want::WhileOn, move |on| {
        settle_buttons(on.file, &t2, on.now, on.notes)?;
        Ok(Ok(()))
    })
    .await;
    match r {
        // Turned off as the writer had it.
        Ok(None) if !on(&core, &home) => ended_off(&core, &home, text),
        Ok(_) => {}
        Err(e) => tracing::warn!(
            "chat: the buttons of a message of {home} were not settled: {}",
            e.message
        ),
    }
}

/// Keeps the key of a message whose wait ended while chat was off.
fn ended_off(core: &Core, home: &str, key: String) {
    let mut m = lock(&core.model);
    let Some(h) = m.chat.homes.get_mut(home) else {
        return;
    };
    if !h.ended_off.contains(&key) {
        h.ended_off.push(key);
    }
    let over = h.ended_off.len().saturating_sub(MAX_ENDED_OFF);
    h.ended_off.drain(..over);
}

/// On the writer, in a step on the home's file with chat on: the buttons of
/// the waits that ended while chat was off are settled, each a change of
/// its message with its own number, before the step's own work.
pub fn settle_ended_off(core: &Core, home: &str, file: &mut ChatFile, notes: &mut members::Notes, now: i64) {
    let keys = {
        let mut m = lock(&core.model);
        if !m.chat.on(home) {
            return;
        }
        match m.chat.homes.get_mut(home) {
            Some(h) if !h.ended_off.is_empty() => std::mem::take(&mut h.ended_off),
            _ => return,
        }
    };
    for k in keys {
        if let Err(e) = settle_buttons(file, &k, now, notes) {
            tracing::warn!("chat: the buttons of a message of {home} were not settled: {e}");
        }
    }
}

/// The buttons that answer of the home's message with this key go, a change
/// of it with its own number told in `notes`: nothing for a message that
/// went, or whose buttons work no more or were settled already.
fn settle_buttons(
    file: &mut ChatFile,
    key: &str,
    now: i64,
    notes: &mut members::Notes,
) -> Result<(), String> {
    let found: Option<(String, i64)> = rusqlite::OptionalExtension::optional(file.conn.query_row(
        "SELECT conversation, place FROM message
         WHERE conversation IN (SELECT conversation FROM member WHERE kind = 'home' AND id = 'home')
           AND author_id IS NULL AND key = ?1",
        params![key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ))
    .map_err(|e| e.to_string())?;
    let Some((cv, place)) = found else {
        return Ok(());
    };
    let Some(row) = message::at_place(&file.conn, &cv, place)? else {
        return Ok(());
    };
    let Some(was) = row.buttons.clone().filter(|b| !super::buttons::gone(b, now)) else {
        return Ok(());
    };
    let b = super::buttons::without_answers(&was, row.at, now, false);
    // Settled already by a press that found the step no longer waiting.
    if b["list"] == was["list"] && b["until"] == was["until"] {
        return Ok(());
    }
    let n = members::step(file, &cv, |conn, held| {
        message::set_json(conn, &cv, place, "buttons", Some(&b))?;
        message::touch(conn, held, &cv, place).map(Ok)
    })?;
    if let Ok(n) = n {
        notes.messages.push(Changed {
            conversation: cv,
            seq: n,
            place,
            only: None,
        });
    }
    Ok(())
}

/// The problems a save of a document by `person` has with chat's members:
/// a rule or routine that names a conversation, or may start from one, is
/// saved only by a person who is a member of it (docs/contracts/rules.md,
/// "Only in conversations its saver is in"). `in: any` and `to: reply` name
/// none; the home not being a member is the engine's check.
pub fn saver_problems(m: &Model, home: &str, person: &str, doc: &Json) -> Vec<rules::Problem> {
    if !m.chat.on(home) {
        return Vec::new();
    }
    let mut out = Vec::new();
    fn walk(m: &Model, home: &str, person: &str, v: &Json, at: &str, out: &mut Vec<rules::Problem>) {
        match v {
            Json::Object(o) => {
                let s = |k: &str| o.get(k).and_then(Json::as_str);
                let named = if s("kind") == Some("message") {
                    s("in").map(|c| (c, "in"))
                } else if s("do") == Some("send_message") {
                    s("to").map(|c| (c, "to"))
                } else {
                    None
                };
                if let Some((c, field)) = named
                    && c != "any"
                    && c != "reply"
                    && index(m, home).is_some_and(|i| i.convs.contains_key(c))
                    && !is_member(m, home, c, person)
                {
                    out.push(rules::Problem::new(
                        format!("{at}/{field}"),
                        rules::ProblemCode::NotMember,
                        format!("you are not a member of {c}, so a document you save may not name it"),
                    ));
                }
                for (k, x) in o {
                    walk(m, home, person, x, &format!("{at}/{k}"), out);
                }
            }
            Json::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    walk(m, home, person, x, &format!("{at}/{i}"), out);
                }
            }
            _ => {}
        }
    }
    walk(m, home, person, doc, "", &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(cv: &str, members: &[&str], pass_on: bool) -> Conv {
        Conv {
            cv: cv.into(),
            name: cv.into(),
            hears: HomeHears::Mentions,
            pass_on,
            members: members.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn what_a_change_of_the_conversations_asks_of_the_rules() {
        let before: BTreeMap<String, Conv> = [
            ("home".to_owned(), conv("cv_f", &["u_amy", "u_bob"], false)),
            ("cv_trip".to_owned(), conv("cv_trip", &["u_amy"], true)),
        ]
        .into();
        assert_eq!(differences(&before, &before), Followed::default());
        // A saver left Family: checked again, and its waits looked at.
        let mut after = before.clone();
        after.insert("home".into(), conv("cv_f", &["u_amy"], false));
        assert_eq!(
            differences(&before, &after),
            Followed {
                recheck: true,
                members: vec!["home".into()]
            }
        );
        // Passing on turned off: checked again, no wait to look at.
        let mut after = before.clone();
        after.insert("cv_trip".into(), conv("cv_trip", &["u_amy"], false));
        assert_eq!(
            differences(&before, &after),
            Followed {
                recheck: true,
                members: vec![]
            }
        );
        // The home taken out of a conversation.
        let mut after = before.clone();
        after.remove("cv_trip");
        assert_eq!(
            differences(&before, &after),
            Followed {
                recheck: true,
                members: vec!["cv_trip".into()]
            }
        );
    }

    #[test]
    fn where_a_document_uses_chat() {
        let doc = json!({ "when": [
            { "id": "a", "kind": "message", "in": "home" },
            { "id": "b", "kind": "message", "in": "any" },
            { "id": "c", "kind": "time", "at": "07:00" }
        ], "then": [
            { "id": "s", "do": "send_message", "to": "cv_trip" },
            { "id": "r", "do": "send_message", "to": "reply" },
            { "id": "w", "do": "wait_for", "trigger": { "id": "x", "kind": "message", "in": "cv_garden" } },
            { "id": "n", "do": "notify", "to": ["u_amy"] }
        ] });
        let (listens, writes, any, reply) = uses_of(&doc).unwrap();
        assert_eq!(listens, ["home", "cv_garden"]);
        assert_eq!(writes, ["cv_trip"]);
        assert!(any && reply);
        assert_eq!(
            uses_of(&json!({ "then": [{ "do": "notify", "to": ["u_amy"] }] })),
            None
        );
    }

    /// A model with chat on in `p_home`, Amy its administrator, Bob with no
    /// right, and these conversations in the index.
    fn model(convs: &[(&str, Conv)]) -> Model {
        let mut m = Model::default();
        m.chat.set(
            "p_home",
            super::super::settings::Settings {
                on: true,
                ..Default::default()
            },
        );
        for (id, rights) in [
            ("u_amy", crate::model::Rights::administrator()),
            ("u_bob", Default::default()),
        ] {
            m.people.insert(
                id.into(),
                crate::model::Person {
                    id: id.into(),
                    name: id.into(),
                    user: Some(id.into()),
                    rights: rights.clone(),
                    own: rights,
                    region: Default::default(),
                    second_step: false,
                    colour: None,
                    kids_name: None,
                },
            );
        }
        let idx = index_mut(&mut m, "p_home").unwrap();
        for (id, c) in convs {
            idx.convs.insert((*id).to_owned(), c.clone());
        }
        m
    }

    fn uses(n: usize, conversation: &str) -> Vec<Use> {
        (0..n)
            .map(|i| Use {
                kind: DocKind::Rule,
                id: format!("r{i}"),
                name: format!("Rule {i}"),
                saver: Some("u_amy".into()),
                listens: vec![conversation.into()],
                writes: Vec::new(),
                any: false,
                reply: false,
            })
            .collect()
    }

    #[test]
    fn the_engine_s_view_answers_from_the_index_while_chat_is_on() {
        let mut m = model(&[("home", conv("cv_f", &["u_amy", "u_bob"], false))]);
        let c = conversation(&m, "p_home", "home").unwrap();
        assert_eq!((c.id.as_str(), c.members.len()), ("home", 2));
        assert!(
            conversation(&m, "p_home", "cv_f").is_none(),
            "Family is named home"
        );
        assert!(is_member(&m, "p_home", "home", "u_bob"));
        assert!(!is_member(&m, "p_home", "home", "u_cleo"));
        m.chat.set("p_home", Default::default());
        assert!(conversation(&m, "p_home", "home").is_none(), "chat off");
    }

    #[test]
    fn who_reads_this_names_at_most_a_hundred_and_only_to_who_may_see_rules() {
        let mut m = model(&[("home", conv("cv_f", &["u_amy", "u_bob"], false))]);
        set_documents(&mut m, "p_home", Documents::new(), uses(MAX_USES + 5, "home"));
        assert_eq!(index(&m, "p_home").unwrap().uses.len(), MAX_USES);
        let a = automations(&m, "p_home", "cv_f", "u_amy");
        assert_eq!(a["count"], json!(MAX_USES));
        assert_eq!(a["documents"].as_array().unwrap().len(), MAX_NAMED);
        assert_eq!(
            a["documents"][0],
            json!({ "type": "rules", "id": "r0", "name": "Rule 0" })
        );
        let b = automations(&m, "p_home", "cv_f", "u_bob");
        assert_eq!(b, json!({ "count": MAX_USES }), "Bob may not see rules");
        assert_eq!(
            automations(&m, "p_home", "cv_other", "u_amy"),
            json!({ "count": 0 })
        );
        // The mark's rule name goes the same way.
        let h = json!({ "as": "done", "rule": "r0", "name": "Rule 0" });
        assert_eq!(
            handled(&m, "p_home", "u_amy", &h),
            json!({ "as": "done", "rule": "Rule 0" })
        );
        assert_eq!(handled(&m, "p_home", "u_bob", &h), json!({ "as": "done" }));
    }

    #[test]
    fn a_saver_out_of_a_conversation_its_document_names_and_any_only_where_they_are() {
        let mut m = model(&[
            ("home", conv("cv_f", &["u_amy", "u_bob"], false)),
            ("cv_trip", conv("cv_trip", &["u_bob"], false)),
        ]);
        let mut u = uses(2, "home");
        u[1].listens = vec!["cv_trip".into()];
        u.push(Use {
            id: "any".into(),
            listens: Vec::new(),
            any: true,
            ..u[0].clone()
        });
        set_documents(&mut m, "p_home", Documents::new(), u);
        assert!(!saver_out(&m, "p_home", DocKind::Rule, "r0"));
        assert!(
            saver_out(&m, "p_home", DocKind::Rule, "r1"),
            "Amy is not in the trip"
        );
        assert!(!saver_out(&m, "p_home", DocKind::Rule, "any"), "any names none");
        // `any` listens where its saver is.
        assert_eq!(automations(&m, "p_home", "cv_f", "u_bob")["count"], json!(2));
        assert_eq!(automations(&m, "p_home", "cv_trip", "u_bob")["count"], json!(1));
        // A save naming a conversation the saver is not in is refused there.
        let doc = json!({ "when": [{ "id": "a", "kind": "message", "in": "cv_trip" }],
            "then": [{ "id": "s", "do": "send_message", "to": "home" }, { "id": "r", "do": "send_message", "to": "reply" }] });
        let p = saver_problems(&m, "p_home", "u_amy", &doc);
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(
            (p[0].at.as_str(), p[0].code),
            ("/when/0/in", rules::ProblemCode::NotMember)
        );
        assert!(saver_problems(&m, "p_home", "u_bob", &doc).is_empty());
    }

    #[test]
    fn a_step_s_parts_as_chat_stores_them() {
        let parts = [
            MessagePart::Text("Good night. ".into()),
            MessagePart::Value(MessageValue::Number {
                number: 3.0,
                unit: None,
            }),
            MessagePart::Words(rules::PartWords("milk".into())),
            MessagePart::Person {
                id: "u_bob".into(),
                name: "Bob".into(),
            },
            MessagePart::Value(MessageValue::Duration(90 * 60 * 1000)),
            MessagePart::Value(MessageValue::Time(7 * 3600 + 30 * 60)),
            MessagePart::Value(MessageValue::Option {
                option: "eco".into(),
                capability: Some("mode".into()),
                field: None,
            }),
        ];
        assert_eq!(
            stored_parts(&parts),
            json!([
                { "kind": "text", "text": "Good night. " },
                { "kind": "value", "value": { "number": 3.0 } },
                { "kind": "text", "text": "milk" },
                { "kind": "text", "text": "Bob" },
                { "kind": "value", "value": { "duration": "PT1H30M" } },
                { "kind": "value", "value": { "time": "07:30:00" } },
                { "kind": "value", "value": { "option": "eco", "capability": "mode" } },
            ])
        );
    }
}
