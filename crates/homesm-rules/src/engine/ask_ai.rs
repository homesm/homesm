//! The step `ask_ai`: the question is written out with its values, sent to
//! the AI model as `language_model.ask`, and the run waits for the outcome
//! like a command's. A confirmed outcome brings the answer (the command's
//! result `answer`), which goes into the step's text variable; no answer
//! is a failure, and its `failed` steps run before `on_failure` applies.
//! The question is never sent again by itself: each one costs. A dry run
//! and a replay send nothing and say what they would ask.

use std::collections::BTreeMap;

use homesm_base::time::SECOND;
use homesm_base::{Data, Outcome};

use super::{Cmd, Engine, Flow, OpState, Run, Seg};
use crate::Home;
use crate::check::{ANSWER, ASK, LANGUAGE_MODEL, MAX_COMMAND_TIMEOUT_MS, MAX_PROMPT};
use crate::doc::{self, Do, Step};
use crate::eval::resolve_parts;
use crate::value::Val;

/// How long the run waits for an answer when the step does not say.
const DEFAULT_TIMEOUT_MS: i64 = 30 * SECOND;
/// The longest answer kept, in characters (the catalogue's limit).
const MAX_ANSWER: usize = 1000;
/// The question and the answer in a trace, at most this many characters each.
const TRACED: usize = 300;

/// An AI model's answer from a command's result, cut to its limit.
pub(super) fn answer_of(capability: &str, result: Option<&BTreeMap<String, Data>>) -> Option<String> {
    if capability != LANGUAGE_MODEL {
        return None;
    }
    let a = result?.get(ANSWER)?.as_str()?.trim();
    (!a.is_empty()).then(|| a.chars().take(MAX_ANSWER).collect())
}

/// The variable of the `ask_ai` step fiber `fi` waits in, if it waits in one.
pub(super) fn asked_into(run: Option<&Run>, fi: u16) -> Option<String> {
    match &run?.top(fi)?.0.what {
        Do::AskAi { into, .. } => Some(into.clone()),
        _ => None,
    }
}

/// Text cut to `max` characters, with an ellipsis when it was longer.
fn shortened(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl Engine {
    /// Runs an `ask_ai` step: sends the question, or says what it would ask.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ask_ai(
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
        let Do::AskAi {
            ai,
            prompt,
            max_words,
            tools,
            into,
            timeout,
            ..
        } = &step.what
        else {
            return Flow::Next;
        };
        let fired = self
            .runs
            .get(&key)
            .and_then(|r| r.facts.part_ref().map(|(d, p)| (d.to_owned(), p.to_owned())));
        let part = resolve_parts(
            home,
            ai,
            fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str())),
            LANGUAGE_MODEL,
        )
        .and_then(|v| v.into_iter().next().ok_or_else(|| "no AI model".to_owned()));
        let (device, part) = match part {
            Ok(x) => x,
            Err(why) => return self.not_asked(home, now, key, fi, t, step, path, i, why),
        };
        self.begin_sink(key);
        let (question, noted) = self.render_noted(home, now, key, prompt);
        if let Some(why) = self.calendar_sink(home, key, &[question.as_str()], super::calendar::Sink::Away) {
            return self.not_asked(home, now, key, fi, t, step, path, i, why);
        }
        let question = question.trim();
        let length = question.chars().count();
        if length == 0 {
            let why = "the question is empty".to_owned();
            return self.not_asked(home, now, key, fi, t, step, path, i, why);
        }
        if length > MAX_PROMPT {
            let why =
                format!("the question is {length} characters long with its values, at most {MAX_PROMPT}");
            return self.not_asked(home, now, key, fi, t, step, path, i, why);
        }
        // A person's words are written as the placeholder.
        let asked = format!("«{}»", shortened(noted.trim(), TRACED));
        if self.is_dry(key) || self.replay {
            // A dry run may be given the answer to pretend ("for this try, it answers …").
            let pretended = self
                .runs
                .get(&key)
                .and_then(|r| r.pretend_steps.get(&step.id).cloned());
            if let (Some(super::StepPretend::Answer(a)), Some(run)) = (pretended, self.runs.get_mut(&key)) {
                run.vars.insert(into.clone(), Val::Text(a.clone()));
                let note = format!(
                    "would ask {device} {part} {asked}; pretended: answered «{}»",
                    shortened(&a, TRACED)
                );
                self.trace_end(key, t, now, "answered", Some(note));
                return Flow::Next;
            }
            // Nothing goes to the AI model: the variable has no answer.
            if let Some(run) = self.runs.get_mut(&key) {
                run.vars.remove(into);
            }
            let note = format!("would ask {device} {part} {asked}; nothing was sent");
            self.trace_end(key, t, now, "dry", Some(note));
            return Flow::Next;
        }
        self.trace_note(key, t, format!("asked {asked}"));
        let mut args = BTreeMap::new();
        args.insert("prompt".to_owned(), Data::Text(question.to_owned()));
        if let Some(n) = max_words {
            args.insert("max_words".to_owned(), Data::Number(f64::from(*n)));
        }
        if !tools.is_empty() {
            args.insert("tools".to_owned(), Data::Text(tools.join(",")));
        }
        let timeout_ms = timeout
            .as_ref()
            .and_then(doc::Dur::ms)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(0, MAX_COMMAND_TIMEOUT_MS);
        // A question that holds a person's words (where a conversation allows it).
        let words = if noted.trim() == question {
            Vec::new()
        } else {
            vec!["prompt".to_owned()]
        };
        let cmd = Cmd {
            device,
            part,
            capability: LANGUAGE_MODEL.to_owned(),
            command: ASK.to_owned(),
            args,
            words,
        };
        let stop = step.on_failure == Some(doc::OnFailure::Stop);
        self.send(home, now, key, fi, t, vec![cmd], true, timeout_ms, stop, false)
    }

    /// The question could not be sent: the step failed, and its `failed`
    /// steps run before `on_failure` applies.
    #[allow(clippy::too_many_arguments)]
    fn not_asked(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        step: &Step,
        path: &[(u16, Seg)],
        i: usize,
        why: String,
    ) -> Flow {
        let lane = matches!(&step.what, Do::AskAi { failed: Some(e), .. } if !e.is_empty());
        if !lane {
            let stop = step.on_failure == Some(doc::OnFailure::Stop);
            return self.failed(home, now, key, t, stop, why);
        }
        self.trace_end(key, t, now, "failed", Some(why));
        self.mark_problem(key);
        let mut p = path.to_vec();
        p.push((i as u16, Seg::Failed));
        self.push_frame(key, fi, p, None);
        Flow::Pushed
    }

    /// The outcome of a question: a confirmed one with an answer puts the
    /// answer in the variable `into`; anything else is a failure. Returns
    /// the step's outcome.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take_answer(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        ops: &mut [OpState],
        worst: Outcome,
        into: &str,
    ) -> Outcome {
        let answer = ops.first().and_then(|o| o.answer.clone());
        match (worst, answer) {
            (Outcome::Confirmed, Some(a)) => {
                let note = format!("answered «{}»", shortened(&a, TRACED));
                if let Some(run) = self.runs.get_mut(&key) {
                    run.vars.insert(into.to_owned(), Val::Text(a));
                }
                self.trace_note(key, t, note);
                // Another path of this run may be waiting on the variable.
                self.wake_on_var(home, now, key, fi, into);
                Outcome::Confirmed
            }
            (Outcome::Confirmed | Outcome::Sent, None) => {
                if let Some(o) = ops.first_mut() {
                    o.outcome = Some(Outcome::Failed);
                    o.evidence = Some(match o.evidence.take() {
                        Some(e) => format!("{e}; no answer came back"),
                        None => "no answer came back".to_owned(),
                    });
                }
                Outcome::Failed
            }
            (other, _) => other,
        }
    }
}
