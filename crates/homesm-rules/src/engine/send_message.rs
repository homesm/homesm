//! The step `send_message` in a run (docs/contracts/rules.md, "Chat"): the
//! message handed to the core as parts with its key, mention, reply,
//! picture, buttons and wait; what a dry run and a replay note instead; the
//! failures that write nothing (`chat_off`, `not_member`, `limit_reached`,
//! `failed`) and the results that write nothing (`nobody`, `no_message`).

use homesm_base::time::format_duration;

use super::chat::{
    MessageKey, MessageMention, MessagePart, MessageReplyTo, MessageValue, PartWords, RunPerson, STORE_BY_MS,
    STORE_LIMIT_MS, counted, people_of,
};
use super::{Engine, Flow, NotifyAction, Output, Run, Seg, StepPretend, Wait, run_var_is_text};
use crate::Home;
use crate::check::{self, MAX_MESSAGE_CHARS, MAX_WAIT_MS};
use crate::doc::{self, ActionDef, Do, Expr, Mention, MessageTo, ReplyTo, Step, TextPart, ValueRef};
use crate::eval::resolve_parts;
use crate::value::{Said, Val, display, from_stored, tidy};

/// A message as stored is at most 16 KiB (docs/contracts/rules.md, "The
/// step `send_message`"); the engine counts the bytes of its words, the
/// core what it stores.
const MAX_MESSAGE_BYTES: usize = 16 * 1024;

/// What a run that no message started writes for a reply: nothing.
const NO_MESSAGE: &str = "no_message";

impl Engine {
    /// Runs one `send_message`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_message(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        step: &Step,
        path: &[(u16, Seg)],
        i: usize,
    ) -> Flow {
        let Do::SendMessage {
            to,
            text,
            mention,
            reply_to,
            picture,
            actions,
            wait,
            answer_from,
            quiet,
            ..
        } = &step.what
        else {
            return Flow::Next;
        };
        let Some(run) = self.runs.get_mut(&key) else {
            return Flow::Ended;
        };
        // Which pass of the step this is in the run: a restart that runs it
        // again before chat said it stored the message gives the same one.
        let pass = match run.redo.remove(&step.id) {
            Some(p) => p,
            None => {
                let p = run.passes.entry(step.id.clone()).or_insert(0);
                *p = p.saturating_add(1);
                *p
            }
        };
        let msg_key = MessageKey {
            run: run.id.clone(),
            step: step.id.clone(),
            pass,
        };
        let (kind, doc_id, dry) = (run.kind, run.doc_id.clone(), run.dry);
        // Where it writes, recorded in its trace at once: what a trace hides
        // is judged by it, whatever the document says later. A `to: reply`
        // in a run no message started writes nowhere and records none.
        let started = run.message.clone();
        let target = match to {
            MessageTo::Home => Some("home".to_owned()),
            MessageTo::Id(c) => Some(c.clone()),
            MessageTo::Reply => started.as_ref().map(|s| s.conversation.clone()),
        };
        if let Some(c) = &target {
            self.trace_conversation(key, t, c);
        }
        if self.replay {
            let note = "would write a message in chat; a replay writes nothing".to_owned();
            self.trace_end(key, t, now, "dry", Some(note));
            return Flow::Next;
        }
        if !home.chat_on() {
            let why = "chat_off: chat is off in this home".to_owned();
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        let Some(conversation) = target else {
            return self.no_message(key, fi, t, now, "no message started this run");
        };
        let reply = match reply_to {
            None => None,
            Some(ReplyTo::Trigger) => match &started {
                Some(s) => Some(MessageReplyTo::Message(s.message.clone())),
                None => return self.no_message(key, fi, t, now, "no message started this run"),
            },
            Some(ReplyTo::Step(s)) => match self.runs.get(&key).and_then(|r| r.sent.get(s)) {
                Some(k) => Some(MessageReplyTo::Key(k.clone())),
                None => {
                    let why = format!("{s} wrote no message in this run");
                    return self.no_message(key, fi, t, now, &why);
                }
            },
        };
        let Some(info) = home.conversation(&conversation) else {
            let why = format!("not_member: the home is not a member of {conversation}");
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        };
        if !home.saver_may(kind, &doc_id, &conversation) {
            if !dry {
                self.chat_issue(kind, &doc_id, super::chat::NOT_MEMBER, now);
            }
            let why = format!(
                "not_member: the person who last saved it is not a member of {}",
                info.name
            );
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        if info.members.is_empty() {
            self.clear_step_vars(key, step);
            let note = "the conversation has no member but the home".to_owned();
            self.trace_end(key, t, now, "nobody", Some(note));
            return Flow::Next;
        }
        self.begin_sink(key);
        let built = self.message_parts(home, now, key, text);
        // What a calendar gave the run goes into the conversation only when
        // every member it has now sees it at that level (rules.md, "Levels").
        let sink = super::calendar::Sink::People(&info.members);
        if let Some(why) = self.calendar_sink(home, key, &built.texts(), sink) {
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        if built.chars > MAX_MESSAGE_CHARS || built.bytes > MAX_MESSAGE_BYTES {
            let why = format!(
                "failed: the message is {} characters long with its values, at most {MAX_MESSAGE_CHARS}",
                built.chars
            );
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        let mention_out = mention.as_ref().map(|m| match m {
            Mention::Everyone => MessageMention::Everyone,
            Mention::People(list) => MessageMention::People(people_of(home, list)),
        });
        let buttons: Vec<NotifyAction> = actions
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
        let wait_ms = wait
            .as_ref()
            .and_then(doc::Dur::ms)
            .map(|w| w.clamp(0, MAX_WAIT_MS));
        let where_ = info.name.clone();
        if dry {
            return self.dry_message(home, now, key, t, step, &where_, &built.noted, wait_ms);
        }
        let everyone = matches!(mention, Some(Mention::Everyone));
        if let Err(why) = self.pace.message(now, &conversation, (kind, &doc_id), everyone) {
            self.chat_issue(kind, &doc_id, super::chat::LIMIT_REACHED, now);
            let why = format!("limit_reached: {why}");
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        // Nobody whose answer counts is a member: written, and the wait ends at once.
        let counts = counted(home, answer_from.as_deref(), mention.as_ref(), &info.members);
        let wait_ms = wait_ms.filter(|_| !counts.is_empty());
        let nobody_counts = wait.is_some() && wait_ms.is_none();
        let fired = self
            .runs
            .get(&key)
            .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
        let camera = picture.as_ref().map(|tg| {
            let f = fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str()));
            resolve_parts(home, tg, f, check::CAMERA)
                .and_then(|v| v.into_iter().next().ok_or_else(|| "no camera".to_owned()))
        });
        let Some(cause) = self.runs.get(&key).map(Run::cause) else {
            return Flow::Ended;
        };
        let wait_until = wait_ms.map(|w| now + w);
        let sent = self.push_output(Output::Message {
            key: msg_key.clone(),
            conversation: conversation.clone(),
            parts: built.parts,
            mention: mention_out,
            reply_to: reply,
            picture: camera.clone().and_then(Result::ok),
            actions: buttons,
            quiet: quiet.unwrap_or(false),
            wait_until,
            source: built.source,
            cause,
            store_by: now + STORE_BY_MS,
        });
        if !sent {
            let why = "failed: too many outputs were waiting for the core".to_owned();
            return self.message_failure(home, now, key, fi, t, step, path, i, &why);
        }
        self.trace_note(key, t, format!("writing in {where_}"));
        match camera {
            Some(Ok((d, p))) => self.trace_note(key, t, format!("with a picture from {d} {p}")),
            Some(Err(why)) => self.trace_note(key, t, format!("without a picture: {why}")),
            None => {}
        }
        if nobody_counts {
            self.trace_note(key, t, "nobody whose answer counts is a member".into());
        }
        self.set_wait(
            key,
            fi,
            Wait::Message {
                key: msg_key,
                conversation,
                stored: false,
                until: now + STORE_LIMIT_MS,
                wait_until,
                nobody: nobody_counts,
                trace: t,
                paced: Some(super::chat::Paced { at: now, everyone }),
            },
        );
        Flow::Wait
    }

    /// A step that writes nothing, as there is no message to reply to.
    fn no_message(&mut self, key: u64, fi: u16, t: Option<usize>, now: i64, why: &str) -> Flow {
        if let Some(step) = self
            .runs
            .get(&key)
            .and_then(|r| r.top(fi))
            .map(|(s, _)| s.clone())
        {
            self.clear_step_vars(key, &step);
        }
        self.trace_end(key, t, now, NO_MESSAGE, Some(why.to_owned()));
        Flow::Next
    }

    /// Takes the values of the variables a step's wait fills.
    fn clear_step_vars(&mut self, key: u64, step: &Step) {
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

    /// A dry run writes nothing: its note says what it would write, and the
    /// try may be told the answer, who gave it, or a reply in words.
    #[allow(clippy::too_many_arguments)]
    fn dry_message(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        t: Option<usize>,
        step: &Step,
        where_: &str,
        noted: &str,
        wait_ms: Option<i64>,
    ) -> Flow {
        let Do::SendMessage {
            answer_into,
            answered_by_into,
            reply_into,
            answer_from,
            ..
        } = &step.what
        else {
            return Flow::Next;
        };
        let pretended = self
            .runs
            .get(&key)
            .and_then(|r| r.pretend_steps.get(&step.id).cloned());
        let mut note = format!("would write in {where_}: {noted}");
        if let Some(w) = wait_ms {
            note.push_str(&format!("; and wait {}", format_duration(w)));
        }
        let named = |p: &str| {
            answer_from
                .as_deref()
                .is_some_and(|f| people_of(home, f).iter().any(|x| x == p))
        };
        self.clear_step_vars(key, step);
        let Some(run) = self.runs.get_mut(&key) else {
            return Flow::Ended;
        };
        let answer = |run: &Run, a: &str| {
            if answer_into
                .as_deref()
                .is_some_and(|v| run_var_is_text(&run.doc, v))
            {
                Val::Text(a.to_owned())
            } else {
                Val::Opt(a.to_owned())
            }
        };
        match pretended {
            Some(StepPretend::Answer(a)) => {
                if let Some(v) = answer_into {
                    let val = answer(run, &a);
                    run.vars.insert(v.clone(), val);
                }
                note.push_str(&format!("; pretended: answered {a}"));
                self.trace_end(key, t, now, "answered", Some(note));
            }
            Some(StepPretend::AnswerBy(a, by)) => {
                if let Some(v) = answer_into {
                    let val = answer(run, &a);
                    run.vars.insert(v.clone(), val);
                }
                if let Some(v) = answered_by_into {
                    run.vars.insert(v.clone(), Val::Person(by.clone()));
                }
                run.behind = Some(RunPerson {
                    person: Some(by.clone()),
                    at_home: true,
                    named: named(&by),
                });
                note.push_str(&format!("; pretended: answered {a} by {by}"));
                self.trace_end(key, t, now, "answered", Some(note));
            }
            Some(StepPretend::Replied(text)) => {
                let said = Said::new(&text, None);
                note.push_str(&format!("; pretended: replied {}", said.placeholder()));
                if let Some(v) = reply_into {
                    run.vars.insert(v.clone(), Val::Words(said));
                }
                self.trace_end(key, t, now, "replied", Some(note));
            }
            _ => self.trace_end(key, t, now, "dry", Some(note)),
        }
        Flow::Next
    }

    /// A `send_message` that writes nothing (`why` starts with its code):
    /// its `failed` steps run, then `on_failure` applies.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn message_failure(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        step: &Step,
        path: &[(u16, Seg)],
        i: usize,
        why: &str,
    ) -> Flow {
        self.clear_step_vars(key, step);
        let lane = matches!(&step.what, Do::SendMessage { failed: Some(e), .. } if !e.is_empty());
        if !lane {
            let stop = step.on_failure == Some(doc::OnFailure::Stop);
            return self.failed(home, now, key, t, stop, why.to_owned());
        }
        self.trace_end(key, t, now, "failed", Some(why.to_owned()));
        self.mark_problem(key);
        let mut p = path.to_vec();
        p.push((i as u16, Seg::Failed));
        self.push_frame(key, fi, p, None);
        Flow::Pushed
    }

    /// The text as parts with typed values, the same with the placeholder
    /// for a person's words (for notes), its length, and whose words it holds.
    fn message_parts(&mut self, home: &dyn Home, now: i64, key: u64, text: &[TextPart]) -> Built {
        let tz = home.time_zone();
        let mut b = Built::default();
        for p in text {
            match p {
                TextPart::Text { text } => {
                    b.push_text(text.clone());
                }
                TextPart::Expr { expr } => {
                    let v = self.eval_run(home, now, key, expr, false).0;
                    match v {
                        None => b.push_text("–".into()),
                        Some(Val::Words(w)) => match w.text() {
                            Some(s) => {
                                b.chars += s.chars().count();
                                b.bytes += s.len();
                                b.noted.push_str(&w.placeholder());
                                if b.source.is_none() {
                                    b.source = w.from().cloned();
                                }
                                b.parts.push(MessagePart::Words(PartWords(s.to_owned())));
                            }
                            None => b.push_text("–".into()),
                        },
                        Some(Val::Person(id)) => {
                            let name = home.person(&id).map_or_else(|| id.clone(), |p| p.name);
                            b.chars += name.chars().count();
                            b.bytes += name.len();
                            b.noted.push_str(&name);
                            b.parts.push(MessagePart::Person { id, name });
                        }
                        Some(v) => match value_part(&v, expr) {
                            Some(mv) => {
                                let shown = display(&v, home, &tz, now);
                                b.chars += shown.chars().count();
                                b.bytes += shown.len();
                                b.noted.push_str(&shown);
                                b.parts.push(MessagePart::Value(mv));
                            }
                            None => {
                                let shown = crate::value::noted(&v, home, &tz, now);
                                if v.has_words() {
                                    // A list that holds words: as words.
                                    let real = display(&v, home, &tz, now);
                                    b.chars += real.chars().count();
                                    b.bytes += real.len();
                                    b.noted.push_str(&shown);
                                    if b.source.is_none() {
                                        b.source = v.words().first().and_then(|w| w.from().cloned());
                                    }
                                    b.parts.push(MessagePart::Words(PartWords(real)));
                                } else {
                                    b.push_text(shown);
                                }
                            }
                        },
                    }
                }
            }
        }
        b
    }
}

/// A message being built from a step's text.
#[derive(Default)]
struct Built {
    parts: Vec<MessagePart>,
    /// As a note writes it: a person's words as the placeholder.
    noted: String,
    chars: usize,
    bytes: usize,
    /// The writer and the message of the words it holds.
    source: Option<(String, String)>,
}

impl Built {
    /// Its words and texts as the members read them, for the check against
    /// sending calendar text where someone may not see it: a value's own
    /// reads of calendars are the run's, and it holds no calendar text.
    fn texts(&self) -> Vec<&str> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                MessagePart::Text(s) | MessagePart::Words(PartWords(s)) => Some(s.as_str()),
                MessagePart::Person { name, .. } => Some(name.as_str()),
                MessagePart::Value(_) => None,
            })
            .collect()
    }

    fn push_text(&mut self, s: String) {
        self.chars += s.chars().count();
        self.bytes += s.len();
        self.noted.push_str(&s);
        self.parts.push(MessagePart::Text(s));
    }
}

/// A number, a duration, an instant, a time of day or an option as a value
/// of the message; an option with its capability and field when the
/// expression reads one of a device.
fn value_part(v: &Val, expr: &Expr) -> Option<MessageValue> {
    Some(match v {
        Val::Num(n, u) => match u.0 {
            Some(id) => MessageValue::Number {
                number: tidy(from_stored(*n, id)),
                unit: Some(id.to_owned()),
            },
            None => MessageValue::Number {
                number: tidy(*n),
                unit: None,
            },
        },
        Val::Duration(ms) => MessageValue::Duration(*ms),
        Val::Instant(ms) => MessageValue::Instant(*ms),
        Val::TimeOfDay(s) => MessageValue::Time(*s),
        Val::Opt(o) => {
            let (capability, field) = match expr {
                Expr::Value {
                    value: ValueRef::Ref {
                        capability, value, ..
                    },
                } => (Some(capability.clone()), Some(value.clone())),
                _ => (None, None),
            };
            MessageValue::Option {
                option: o.clone(),
                capability,
                field,
            }
        }
        _ => return None,
    })
}
