//! Checking what rules have of chat (docs/contracts/rules.md, "Chat"): the
//! trigger `message` and the step `send_message`, groups of people where
//! people may stand, the conversations the home is a member of, chat being
//! on, and what a recipe may not name.

use super::{Ck, MAX_WAIT_MS, Scope, idx, ptr, walk_steps};
use crate::doc::{
    ActionDef, Conversation, Do, Document, Dur, Mention, MessageTo, ReplyTo, Target, TextPart, Words,
};
use crate::{ConversationInfo, DocKind, ProblemCode};

/// The longest message a `send_message` writes, in characters: the check
/// counts its own text, the core refuses one longer once its values are in.
pub const MAX_MESSAGE_CHARS: usize = 4000;

/// The fields of one `send_message`, as the check reads them.
pub(super) struct SendMessage<'s> {
    pub to: &'s MessageTo,
    pub text: &'s [TextPart],
    pub mention: Option<&'s Mention>,
    pub reply_to: Option<&'s ReplyTo>,
    pub picture: Option<&'s Target>,
    pub actions: Option<&'s [ActionDef]>,
    pub wait: Option<&'s Dur>,
    pub answer_into: Option<&'s str>,
    pub answered_by_into: Option<&'s str>,
    pub reply_into: Option<&'s str>,
    pub answer_from: Option<&'s [String]>,
}

impl Words {
    /// The field it is written in.
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Words::Contains(_) => "contains",
            Words::StartsWith(_) => "starts_with",
            Words::Equals(_) => "equals",
        }
    }
}

impl Ck<'_> {
    /// Chat is off in this home: a use of it is a problem that Rule health
    /// shows. A recipe is checked without a home, so not for it.
    fn chat_on_here(&mut self, at: &str, what: &str) {
        if !self.portable && !self.home.chat_on() {
            self.prob(
                at,
                ProblemCode::ChatOff,
                format!("chat is off in this home, so {what} does nothing until it is on"),
            );
        }
    }

    /// A conversation the document names (`home` for Family, or a `cv_`
    /// id): the home must be a member of it. A recipe names only `home`.
    pub(super) fn conversation(&mut self, id: &str, at: &str) -> Option<ConversationInfo> {
        if self.portable {
            if id != "home" {
                self.prob(
                    at,
                    ProblemCode::WrongType,
                    "a recipe names only home and reply as conversations: a home's conversations are its own",
                );
            }
            return None;
        }
        if !self.home.chat_on() {
            return None;
        }
        let found = self.home.conversation(id);
        if found.is_none() {
            let what = if id == "home" {
                "Family".to_owned()
            } else {
                format!("the conversation {id}")
            };
            self.prob(
                at,
                ProblemCode::NotMember,
                format!("the home is not a member of {what}"),
            );
        }
        found
    }

    /// A person (`u_`) or a group of people (`g_`) the document names. A
    /// recipe names no group: a home's groups are its own.
    pub(super) fn person_or_group(&mut self, id: &str, at: &str) {
        if !crate::doc::is_people_group(id) {
            self.person(id, at);
            return;
        }
        if self.portable {
            self.prob(
                at,
                ProblemCode::WrongType,
                "a recipe names no group of people: a home's groups are its own",
            );
        } else if self.home.people_group(id).is_none() {
            self.prob(
                at,
                ProblemCode::UnknownId,
                format!("there is no group of people {id}"),
            );
        }
    }

    /// The trigger `message`, also as a `wait_for`'s.
    pub(super) fn message_trigger(
        &mut self,
        in_: &Conversation,
        from: Option<&[String]>,
        words: Option<&Words>,
        at: &str,
    ) {
        self.chat_on_here(at, "a message trigger");
        let pi = ptr(at, "in");
        match in_ {
            Conversation::Home => {
                self.conversation("home", &pi);
            }
            Conversation::Id(cv) => {
                self.conversation(cv, &pi);
            }
            Conversation::Any => {}
        }
        for (i, p) in from.unwrap_or(&[]).iter().enumerate() {
            self.person_or_group(p, &idx(&ptr(at, "from"), i));
        }
        if let Some(w) = words {
            let pw = ptr(&ptr(at, "words"), w.key());
            for (i, t) in w.texts().iter().enumerate() {
                if crate::fold(t).is_empty() {
                    self.prob(
                        idx(&pw, i),
                        ProblemCode::Shape,
                        "these words are only spaces: nothing is left to match",
                    );
                }
            }
        }
    }

    /// The conversation every `message` trigger of the rule names, when
    /// they all name the same one (`any` names none).
    pub(super) fn one_trigger_conversation(&self) -> Option<&Conversation> {
        let mut ins = self.triggers.iter().filter_map(|t| t.message.as_ref());
        let first = ins.next()?;
        if *first == Conversation::Any || ins.any(|c| c != first) {
            return None;
        }
        Some(first)
    }

    /// `to: reply` and `reply_to: trigger` need a message that started the
    /// run: a routine has none, nor a rule without a `message` trigger.
    fn needs_message(&mut self, at: &str, what: &str) -> bool {
        if matches!(self.this, Document::Routine(_)) {
            self.prob(
                at,
                ProblemCode::UnknownId,
                format!("a routine has no message that started it, so it cannot use {what}"),
            );
            return false;
        }
        if !self.triggers.iter().any(|t| t.message.is_some()) {
            self.prob(
                at,
                ProblemCode::UnknownId,
                format!("no trigger of this rule is a message, so it cannot use {what}"),
            );
            return false;
        }
        true
    }

    /// The `to` of the `send_message` step with this id, if it is one.
    fn step_to(&self, id: &str) -> Option<Option<MessageTo>> {
        let mut found = None;
        let steps = match self.this {
            Document::Recipe(r) => &r.rule.then,
            d => d.steps(),
        };
        walk_steps(steps, &mut |s| {
            if s.id == id && found.is_none() {
                found = Some(match &s.what {
                    Do::SendMessage { to, .. } => Some(to.clone()),
                    _ => None,
                });
            }
        });
        found
    }

    pub(super) fn send_message(&mut self, m: SendMessage, at: &str, scope: Scope) {
        self.chat_on_here(at, "send_message");
        let pt = ptr(at, "to");
        match m.to {
            MessageTo::Reply => {
                self.needs_message(&pt, "to: reply");
            }
            MessageTo::Home => {
                self.conversation("home", &pt);
            }
            MessageTo::Id(cv) => {
                self.conversation(cv, &pt);
            }
        }
        let mut chars = 0;
        for (i, tp) in m.text.iter().enumerate() {
            match tp {
                TextPart::Expr { expr } => {
                    self.root(expr, &ptr(&idx(&ptr(at, "text"), i), "expr"), scope);
                }
                TextPart::Text { text } => chars += text.chars().count(),
            }
        }
        if chars > MAX_MESSAGE_CHARS {
            self.prob(
                ptr(at, "text"),
                ProblemCode::Limit,
                format!(
                    "the message is {chars} characters long without its values, at most {MAX_MESSAGE_CHARS}"
                ),
            );
        }
        // Text that others see: saved as for a group of recipients, and at
        // each run against the conversation's members then (rules.md,
        // "Levels").
        let parts: Vec<&TextPart> = m.text.iter().collect();
        self.calendar_sink(&parts, super::calendar::SaveSink::Everyone, at);
        if let Some(Mention::People(people)) = m.mention {
            for (i, p) in people.iter().enumerate() {
                self.person_or_group(p, &idx(&ptr(at, "mention"), i));
            }
        }
        let pr = ptr(at, "reply_to");
        match m.reply_to {
            Some(ReplyTo::Trigger) => {
                if self.needs_message(&pr, "reply_to: trigger") && *m.to != MessageTo::Reply {
                    let same = match (self.one_trigger_conversation(), m.to) {
                        (Some(Conversation::Home), MessageTo::Home) => true,
                        (Some(Conversation::Id(a)), MessageTo::Id(b)) => a == b,
                        _ => false,
                    };
                    if !same {
                        self.prob(
                            &pr,
                            ProblemCode::WrongType,
                            "a reply is to a message of the same conversation: write to: reply, or to the one conversation every message trigger of the rule hears in",
                        );
                    }
                }
            }
            Some(ReplyTo::Step(id)) => match self.step_to(id) {
                None => self.prob(
                    ptr(&pr, "step"),
                    ProblemCode::UnknownId,
                    format!("there is no step {id}"),
                ),
                Some(None) => self.prob(
                    ptr(&pr, "step"),
                    ProblemCode::WrongType,
                    format!("{id} writes no message: it is not a send_message"),
                ),
                Some(Some(t)) if t != *m.to => self.prob(
                    ptr(&pr, "step"),
                    ProblemCode::WrongType,
                    format!(
                        "a reply is to a message of the same conversation, and {id} writes to {}",
                        t.as_str()
                    ),
                ),
                Some(Some(_)) => {}
            },
            None => {}
        }
        if let Some(t) = m.picture {
            self.picture(t, &ptr(at, "picture"), scope);
        }
        let mut answers = 0;
        for (i, a) in m.actions.unwrap_or(&[]).iter().enumerate() {
            match a {
                ActionDef::Routine { routine, .. } => {
                    if !self.portable && (self.docs)(DocKind::Routine, routine).is_none() {
                        self.prob(
                            ptr(&idx(&ptr(at, "actions"), i), "routine"),
                            ProblemCode::UnknownId,
                            format!("there is no routine {routine}"),
                        );
                    }
                }
                ActionDef::Answer { .. } => answers += 1,
            }
        }
        self.duration_field(m.wait, &ptr(at, "wait"), MAX_WAIT_MS);
        if m.wait.is_some() && answers == 0 && m.reply_into.is_none() {
            self.prob(
                ptr(at, "wait"),
                ProblemCode::MissingArgument,
                "a wait for an answer needs a button that answers, or reply_into for a reply in words",
            );
        }
        if m.wait.is_none() && answers > 0 {
            self.prob(
                ptr(at, "wait"),
                ProblemCode::MissingArgument,
                "a button that answers needs wait: how long to wait for the answer; a routine's button needs none",
            );
        }
        for (key, v) in [
            ("answer_into", m.answer_into),
            ("answered_by_into", m.answered_by_into),
            ("reply_into", m.reply_into),
        ] {
            if v.is_some() && m.wait.is_none() {
                self.prob(
                    ptr(at, key),
                    ProblemCode::MissingArgument,
                    format!("{key} needs wait: how long to wait for the answer"),
                );
            }
        }
        for (i, p) in m.answer_from.unwrap_or(&[]).iter().enumerate() {
            self.person_or_group(p, &idx(&ptr(at, "answer_from"), i));
        }
    }
}
