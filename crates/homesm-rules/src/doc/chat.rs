//! Reading what rules have of chat (docs/contracts/rules.md, "Chat"): the
//! trigger `message` (where, from whom, which words, with a picture or
//! without) and the step `send_message` (where, the text, whom it mentions,
//! what it replies to, a camera's picture, buttons, the wait for an answer
//! and the variables it fills). Groups of people (`g_`) stand beside people
//! (`u_`) here and in a notification's `to`.

use serde::{Serialize, Serializer};
use serde_json::Value;

use super::{ActionDef, Do, Obj, Ps, Target, When, flip, idx, is_short_id, is_var, prefixed, ptr};

/// The fields of the trigger besides `id` and `kind`.
pub(super) const TRIGGER_FIELDS: &[&str] = &["id", "kind", "in", "from", "words", "with_picture"];

/// The fields of the step besides those every step has.
pub(super) const FIELDS: &[&str] = &[
    "to",
    "text",
    "mention",
    "reply_to",
    "picture",
    "actions",
    "wait",
    "answer_into",
    "answered_by_into",
    "reply_into",
    "answer_from",
    "quiet",
    "failed",
];

/// People and groups of people a `message` trigger's `from` names, at most.
pub const MAX_FROM: usize = 20;
/// Texts in a trigger's `words`, at most, and the characters of each.
pub const MAX_WORDS: usize = 10;
pub const MAX_WORD_CHARS: usize = 40;
/// People and groups of people a `send_message` mentions, at most.
pub const MAX_MENTION: usize = 10;
/// People and groups of people whose answer counts, at most.
pub const MAX_ANSWER_FROM: usize = 20;
/// People and groups of people a notification is sent to, at most (as for
/// people before groups were added).
pub const MAX_NOTIFY_TO: usize = 100;

/// A conversation of chat (`cv_…`), as the core makes its ids.
pub fn is_conversation(s: &str) -> bool {
    s.strip_prefix("cv_").is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A group of people (`g_…`).
pub fn is_people_group(s: &str) -> bool {
    prefixed(s, "g_")
}

/// Where a `message` trigger hears: `in`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conversation {
    /// Family, the conversation every home has once chat is on.
    Home,
    /// Any conversation the home is in and the rule's saver is a member of.
    Any,
    /// One conversation by its id (`cv_…`).
    Id(String),
}

impl Conversation {
    /// As the document writes it: `home`, `any` or the id.
    pub fn as_str(&self) -> &str {
        match self {
            Conversation::Home => "home",
            Conversation::Any => "any",
            Conversation::Id(id) => id,
        }
    }
}

impl Serialize for Conversation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// Where a `send_message` writes: `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageTo {
    /// Family.
    Home,
    /// The conversation of the message that started the run.
    Reply,
    /// One conversation by its id (`cv_…`).
    Id(String),
}

impl MessageTo {
    /// As the document writes it: `home`, `reply` or the id.
    pub fn as_str(&self) -> &str {
        match self {
            MessageTo::Home => "home",
            MessageTo::Reply => "reply",
            MessageTo::Id(id) => id,
        }
    }
}

impl Serialize for MessageTo {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// The words a `message` trigger listens for, any of which matches
/// ([`crate::words_match`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Words {
    /// Where a word of the message begins.
    Contains(Vec<String>),
    /// The whole text without the mention of the home begins with it.
    StartsWith(Vec<String>),
    /// The whole text without the mention of the home is it.
    Equals(Vec<String>),
}

impl Words {
    /// The texts, whichever way they match.
    pub fn texts(&self) -> &[String] {
        match self {
            Words::Contains(t) | Words::StartsWith(t) | Words::Equals(t) => t,
        }
    }
}

/// Whom a `send_message` mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mention {
    /// The conversation's members.
    Everyone,
    /// People (`u_`) and groups of people (`g_`).
    People(Vec<String>),
}

impl Serialize for Mention {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Mention::Everyone => s.serialize_str("everyone"),
            Mention::People(p) => p.serialize(s),
        }
    }
}

/// What a `send_message` replies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyTo {
    /// The message that started the run.
    Trigger,
    /// The latest message that `send_message` step wrote in this run.
    Step(String),
}

impl Serialize for ReplyTo {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            ReplyTo::Trigger => s.serialize_str("trigger"),
            ReplyTo::Step(id) => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("step", id)?;
                m.end()
            }
        }
    }
}

impl Ps {
    /// People and groups of people: 1 to `max`, each once when `unique`.
    pub(super) fn people_and_groups(
        &mut self,
        v: &Value,
        at: &str,
        max: usize,
        unique: bool,
    ) -> Option<Vec<String>> {
        let a = self.array(v, at, 1, max)?;
        let mut out: Vec<String> = Vec::new();
        let mut ok = true;
        for (i, p) in a.iter().enumerate() {
            let s = self.string(p, &idx(at, i));
            match self.checked(
                s,
                &idx(at, i),
                |s| super::is_person(s) || is_people_group(s),
                "a person's id or a group of people's id",
            ) {
                Some(s) if unique && out.contains(&s) => {
                    self.bad(idx(at, i), format!("{s} is listed twice"));
                    ok = false;
                }
                Some(s) => out.push(s),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    /// The trigger `message`, from its object (the fields are already
    /// known to be its own).
    pub(super) fn message_trigger(&mut self, m: &Obj, at: &str) -> Option<When> {
        let in_ = self.req_str(m, at, "in").and_then(|s| match s.as_str() {
            "home" => Some(Conversation::Home),
            "any" => Some(Conversation::Any),
            _ if is_conversation(&s) => Some(Conversation::Id(s)),
            _ => {
                self.bad(
                    ptr(at, "in"),
                    format!("`{s}` is not home, any or a conversation's id (cv_…)"),
                );
                None
            }
        });
        let from = m
            .get("from")
            .map(|x| self.people_and_groups(x, &ptr(at, "from"), MAX_FROM, true));
        let words = m.get("words").map(|x| self.words(x, &ptr(at, "words")));
        let with_picture = self.opt_bool(m, at, "with_picture");
        if m.contains_key("with_picture") && with_picture.is_none() {
            return None;
        }
        Some(When::Message {
            in_: in_?,
            from: flip(from)?,
            words: flip(words)?,
            with_picture,
        })
    }

    fn words(&mut self, v: &Value, at: &str) -> Option<Words> {
        let m = self.obj(v, at, "words", &["contains", "starts_with", "equals"])?;
        if m.len() != 1 {
            self.bad(at, "one of contains, starts_with and equals");
            return None;
        }
        let (key, list) = m.iter().next()?;
        let pl = ptr(at, key);
        let a = self.array(list, &pl, 1, MAX_WORDS)?;
        let mut texts = Vec::new();
        let mut ok = true;
        for (i, x) in a.iter().enumerate() {
            let s = self.string(x, &idx(&pl, i));
            match self.text_len(s, &idx(&pl, i), 1, MAX_WORD_CHARS) {
                Some(s) => texts.push(s),
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        Some(match key.as_str() {
            "contains" => Words::Contains(texts),
            "starts_with" => Words::StartsWith(texts),
            _ => Words::Equals(texts),
        })
    }

    /// The step `send_message`.
    pub(super) fn send_message(&mut self, m: &Obj, at: &str, depth: u32) -> Option<Do> {
        let to = self.req_str(m, at, "to").and_then(|s| match s.as_str() {
            "home" => Some(MessageTo::Home),
            "reply" => Some(MessageTo::Reply),
            _ if is_conversation(&s) => Some(MessageTo::Id(s)),
            _ => {
                self.bad(
                    ptr(at, "to"),
                    format!("`{s}` is not home, reply or a conversation's id (cv_…)"),
                );
                None
            }
        });
        let text = self
            .req(m, at, "text")
            .and_then(|x| self.text_parts(x, &ptr(at, "text")));
        let mention = m.get("mention").map(|x| {
            let at = ptr(at, "mention");
            match x.as_str() {
                Some("everyone") => Some(Mention::Everyone),
                Some(other) => {
                    self.bad(at, format!("`{other}` is not everyone or a list of people"));
                    None
                }
                None => self
                    .people_and_groups(x, &at, MAX_MENTION, true)
                    .map(Mention::People),
            }
        });
        let reply_to = m.get("reply_to").map(|x| {
            let at = ptr(at, "reply_to");
            if x.as_str() == Some("trigger") {
                return Some(ReplyTo::Trigger);
            }
            if x.is_string() {
                self.bad(at, "must be trigger or { \"step\": id }");
                return None;
            }
            let o = self.obj(x, &at, "reply_to", &["step"])?;
            self.req_pat(o, &at, "step", is_short_id, "a step's id")
                .map(ReplyTo::Step)
        });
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
        let actions: Option<Option<Vec<ActionDef>>> =
            m.get("actions").map(|x| self.actions(x, &ptr(at, "actions")));
        let wait = self.opt_dur(m, at, "wait");
        let answer_into = self.opt_pat(m, at, "answer_into", is_var, "a variable name");
        let answered_by_into = self.opt_pat(m, at, "answered_by_into", is_var, "a variable name");
        let reply_into = self.opt_pat(m, at, "reply_into", is_var, "a variable name");
        let answer_from = m
            .get("answer_from")
            .map(|x| self.people_and_groups(x, &ptr(at, "answer_from"), MAX_ANSWER_FROM, true));
        let quiet = self.opt_bool(m, at, "quiet");
        let failed = m
            .get("failed")
            .map(|x| self.steps(x, &ptr(at, "failed"), depth + 1));
        let wrong = |key: &str, got: bool| m.contains_key(key) && !got;
        if wrong("answer_into", answer_into.is_some())
            || wrong("answered_by_into", answered_by_into.is_some())
            || wrong("reply_into", reply_into.is_some())
            || wrong("quiet", quiet.is_some())
        {
            return None;
        }
        Some(Do::SendMessage {
            to: to?,
            text: text?,
            mention: flip(mention)?,
            reply_to: flip(reply_to)?,
            picture: flip(picture)?,
            actions: flip(actions)?,
            wait: wait?,
            answer_into,
            answered_by_into,
            reply_into,
            answer_from: flip(answer_from)?,
            quiet,
            failed: flip(failed)?,
        })
    }
}
