//! Words stay where they were written (docs/contracts/rules.md, "Words stay
//! where they were written"): a pass of its own, beside the types, that
//! follows a person's words from where a document reads them
//! (`trigger.text`, a `send_message`'s `reply_into`) through its variables
//! to everything that takes text, and refuses them (`words_stay`) wherever
//! they would leave the conversation they came from, unless every
//! conversation they can come from allows passing them on.

use std::collections::{BTreeMap, BTreeSet};

use super::{Ck, idx, ptr, under};
use crate::ProblemCode;
use crate::doc::{Conversation, Do, Expr, Fact, MessageTo, Op, Step, TextPart, Variable};

/// Where words come from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    /// The message that started the run: `trigger.text`.
    Trigger,
    /// The reply to a `send_message`, by that step's `to` as written.
    Asked(String),
}

/// The variables that carry words, and from where.
type Carriers = BTreeMap<String, BTreeSet<Origin>>;

/// Where words come from in one expression: nothing for anything that gives
/// true or false or a number (a comparison, a count, a length).
fn carries(e: &Expr, vars: &Carriers) -> BTreeSet<Origin> {
    match e {
        Expr::Trigger { trigger: Fact::Text } => BTreeSet::from([Origin::Trigger]),
        Expr::Var { var } => vars.get(var).cloned().unwrap_or_default(),
        Expr::List { list } => list.iter().flat_map(|x| carries(x, vars)).collect(),
        Expr::Op { op, args } => match op {
            Op::Lower | Op::Upper | Op::Join => args.iter().flat_map(|x| carries(x, vars)).collect(),
            Op::Eq
            | Op::Ne
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::Between
            | Op::And
            | Op::Or
            | Op::Not
            | Op::In
            | Op::Contains
            | Op::StartsWith
            | Op::EndsWith
            | Op::Length
            | Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Min
            | Op::Max
            | Op::Abs
            | Op::Round
            | Op::Clamp => BTreeSet::new(),
        },
        // The home's values, functions of the home and the other facts (the
        // writer, the conversation, the time) are not words.
        _ => BTreeSet::new(),
    }
}

fn parts_carry(parts: &[TextPart], vars: &Carriers) -> Vec<(usize, BTreeSet<Origin>)> {
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            TextPart::Expr { expr } => Some((i, carries(expr, vars))),
            TextPart::Text { .. } => None,
        })
        .filter(|(_, o)| !o.is_empty())
        .collect()
}

/// Everything in the steps that sets a variable, and what it sets it from.
fn setters<'a>(steps: &'a [Step], out: &mut Vec<(&'a str, Setter<'a>)>) {
    super::walk_steps(steps, &mut |s| match &s.what {
        Do::Set { variable, value } => out.push((variable, Setter::Expr(value))),
        Do::Repeat {
            for_each: Some(fe), ..
        } => out.push((&fe.var, Setter::Expr(&fe.items))),
        Do::SendMessage {
            to,
            reply_into: Some(v),
            ..
        } => out.push((v, Setter::Reply(to))),
        _ => {}
    });
}

enum Setter<'a> {
    Expr(&'a Expr),
    Reply(&'a MessageTo),
}

/// A place that takes words, and the conversation it writes in when it is
/// a `send_message`.
struct Sink {
    at: String,
    what: &'static str,
    origins: BTreeSet<Origin>,
    to: Option<MessageTo>,
}

fn sinks(steps: &[Step], at: &str, vars: &Carriers, out: &mut Vec<Sink>) {
    for (i, s) in steps.iter().enumerate() {
        let p = idx(at, i);
        let parts = |key: &str,
                     list: &[TextPart],
                     what: &'static str,
                     to: Option<&MessageTo>,
                     out: &mut Vec<Sink>| {
            for (j, origins) in parts_carry(list, vars) {
                out.push(Sink {
                    at: ptr(&idx(&ptr(&p, key), j), "expr"),
                    what,
                    origins,
                    to: to.cloned(),
                });
            }
        };
        match &s.what {
            Do::SendMessage { to, text, .. } => parts("text", text, "a message", Some(to), out),
            Do::Notify { title, message, .. } => {
                parts(
                    "title",
                    title.as_deref().unwrap_or(&[]),
                    "a notification",
                    None,
                    out,
                );
                parts("message", message, "a notification", None, out);
            }
            Do::Say { text, .. } => parts("text", text, "a voice", None, out),
            Do::AskAi { prompt, .. } => parts("prompt", prompt, "a question to an AI model", None, out),
            Do::WebRequest {
                path, headers, body, ..
            } => {
                parts("path", path.as_deref().unwrap_or(&[]), "a web request", None, out);
                for (h, header) in headers.iter().enumerate() {
                    for (j, origins) in parts_carry(&header.value, vars) {
                        out.push(Sink {
                            at: ptr(&idx(&ptr(&idx(&ptr(&p, "headers"), h), "value"), j), "expr"),
                            what: "a web request",
                            origins,
                            to: None,
                        });
                    }
                }
                parts("body", body.as_deref().unwrap_or(&[]), "a web request", None, out);
            }
            Do::Command { args, .. } | Do::RunRoutine { args, .. } => {
                let what = if matches!(s.what, Do::Command { .. }) {
                    "a command"
                } else {
                    "a routine's arguments"
                };
                for (k, e) in args.iter().flatten() {
                    let origins = carries(e, vars);
                    if !origins.is_empty() {
                        out.push(Sink {
                            at: ptr(&ptr(&p, "args"), k),
                            what,
                            origins,
                            to: None,
                        });
                    }
                }
            }
            Do::If { branches, otherwise } => {
                for (b, br) in branches.iter().enumerate() {
                    sinks(&br.then, &ptr(&idx(&ptr(&p, "branches"), b), "then"), vars, out);
                }
                if let Some(e) = otherwise {
                    sinks(e, &ptr(&p, "else"), vars, out);
                }
            }
            Do::Repeat { steps, .. } => sinks(steps, &ptr(&p, "steps"), vars, out),
            Do::Parallel { branches, .. } => {
                for (b, br) in branches.iter().enumerate() {
                    sinks(br, &idx(&ptr(&p, "branches"), b), vars, out);
                }
            }
            _ => {}
        }
        for (place, e) in s.what.inner_lists() {
            sinks(e, &under(&p, place), vars, out);
        }
    }
}

impl Ck<'_> {
    /// The pass. `variables` are the document's declared variables and
    /// parameters, whose first values may carry words too.
    pub(super) fn words_stay(&mut self, steps: &[Step], variables: &[&[Variable]], at: &str) {
        // While chat is off the home tells no conversation's setting, and no
        // words come: the document shows `chat_off` and stays as it is; the
        // pass runs again when chat is on and the home's rules are checked.
        if !self.portable && !self.home.chat_on() {
            return;
        }
        let mut set: Vec<(&str, Setter)> = Vec::new();
        for list in variables {
            for v in list.iter() {
                if let Some(e) = &v.initial {
                    set.push((&v.name, Setter::Expr(e)));
                }
            }
        }
        setters(steps, &mut set);
        let mut vars: Carriers = BTreeMap::new();
        // Every pass carries each origin at least one link further along the
        // chain of variables that leads to it, and a chain has at most as many
        // links as there are setters: so one pass more than the setters always
        // reaches the fixed point, which a fixed number of passes would not
        // (a routine's 70 parameters and variables, set back to front). The
        // setters are bounded by the document's own limits.
        for _ in 0..=set.len() {
            let mut changed = false;
            for (name, from) in &set {
                let origins = match from {
                    Setter::Expr(e) => carries(e, &vars),
                    Setter::Reply(to) => BTreeSet::from([Origin::Asked(to.as_str().to_owned())]),
                };
                if origins.is_empty() {
                    continue;
                }
                let have = vars.entry((*name).to_owned()).or_default();
                let before = have.len();
                have.extend(origins);
                changed |= have.len() != before;
            }
            if !changed {
                break;
            }
        }
        let mut found = Vec::new();
        sinks(steps, at, &vars, &mut found);
        for sink in found {
            let mut refused: Vec<String> = Vec::new();
            for o in &sink.origins {
                let very = sink.to.as_ref().is_some_and(|to| self.very_conversation(o, to));
                if very || self.passes_on(o) {
                    continue;
                }
                for name in self.origin_names(o) {
                    if !refused.contains(&name) {
                        refused.push(name);
                    }
                }
            }
            if refused.is_empty() {
                continue;
            }
            self.prob(
                sink.at,
                ProblemCode::WordsStay,
                format!(
                    "a person's words from {} stay there: {} may take them only where every conversation they can come from allows \"Automations may pass on what is written here\"",
                    refused.join(", "),
                    sink.what
                ),
            );
        }
    }

    /// Whether the document alone makes certain that a `send_message` to
    /// `to` writes into the conversation the words came from.
    fn very_conversation(&self, o: &Origin, to: &MessageTo) -> bool {
        match o {
            Origin::Trigger => match to {
                MessageTo::Reply => true,
                MessageTo::Home => self.one_trigger_conversation() == Some(&Conversation::Home),
                MessageTo::Id(cv) => {
                    matches!(self.one_trigger_conversation(), Some(Conversation::Id(x)) if x == cv)
                }
            },
            Origin::Asked(asked) => asked == to.as_str(),
        }
    }

    /// The conversations words of this origin can come from, as written:
    /// `None` when `any` is among them.
    fn origin_conversations(&self, o: &Origin) -> Option<Vec<String>> {
        let from_triggers = || -> Option<Vec<String>> {
            let mut out = Vec::new();
            for c in self.triggers.iter().filter_map(|t| t.message.as_ref()) {
                match c {
                    Conversation::Any => return None,
                    c => out.push(c.as_str().to_owned()),
                }
            }
            Some(out)
        };
        match o {
            Origin::Trigger => from_triggers(),
            Origin::Asked(to) if to == "reply" => from_triggers(),
            Origin::Asked(to) => Some(vec![to.clone()]),
        }
    }

    /// Whether every conversation the words can come from allows passing
    /// them on; `any` never does, and a recipe knows no conversation.
    fn passes_on(&self, o: &Origin) -> bool {
        if self.portable {
            return false;
        }
        match self.origin_conversations(o) {
            None => false,
            Some(list) => {
                !list.is_empty()
                    && list
                        .iter()
                        .all(|c| self.home.conversation(c).is_some_and(|i| i.pass_on))
            }
        }
    }

    /// The names of the conversations that do not allow passing on, for the
    /// problem's message.
    fn origin_names(&self, o: &Origin) -> Vec<String> {
        match self.origin_conversations(o) {
            None => vec!["any conversation".to_owned()],
            Some(list) => list
                .iter()
                .filter(|c| self.portable || !self.home.conversation(c).is_some_and(|i| i.pass_on))
                .map(|c| match (self.portable, self.home.conversation(c)) {
                    (false, Some(info)) => info.name,
                    _ if c == "home" => "Family".to_owned(),
                    _ => c.clone(),
                })
                .collect(),
        }
    }
}
