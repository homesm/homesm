//! The step `web_request`: its address, headers and body are written out
//! with their values (a value in the address percent-encoded, one in a
//! JSON body escaped as a JSON string's text, one in a form encoded as a
//! form's), sent to the web service as `web_request.request`, and the run
//! waits for the outcome like a command's. A confirmed outcome brings the
//! answer's body (the command's result `body`), which goes into the step's
//! text variable when it names one. A failure (no answer, a status that is
//! not 2xx) runs the step's `failed` steps before `on_failure` applies; the
//! request is never sent again by itself, as it may not be safe to send
//! twice. A dry run and a replay send nothing and say what they would send.

use std::collections::BTreeMap;

use homesm_base::time::SECOND;
use homesm_base::{Data, Outcome};

use super::{Cmd, Engine, Flow, OpState, Run, Seg};
use crate::Home;
use crate::check::{
    MAX_COMMAND_TIMEOUT_MS,
    web_request::{BODY, MAX_BODY, MAX_PATH, REQUEST, WEB_REQUEST},
};
use crate::doc::{self, Do, Step, TextPart};
use crate::eval::resolve_parts;
use crate::value::Val;

/// How long the run waits for an answer when the step does not say.
const DEFAULT_TIMEOUT_MS: i64 = 10 * SECOND;
/// The longest answer kept in the variable, in characters.
const MAX_ANSWER: usize = 1000;
/// What a trace shows of the request and the answer, in characters.
const TRACED: usize = 300;

/// A web service's answer from a command's result.
pub(super) fn answer_of(capability: &str, result: Option<&BTreeMap<String, Data>>) -> Option<String> {
    if capability != WEB_REQUEST {
        return None;
    }
    let b = result
        .and_then(|r| r.get(BODY))
        .and_then(|d| d.as_str())
        .unwrap_or("");
    Some(b.chars().take(MAX_ANSWER).collect())
}

/// The variable of the `web_request` step fiber `fi` waits in (none when
/// the step keeps no answer), if it waits in one.
pub(super) fn requested_into(run: Option<&Run>, fi: u16) -> Option<Option<String>> {
    match &run?.top(fi)?.0.what {
        Do::WebRequest { into, .. } => Some(into.clone()),
        _ => None,
    }
}

fn shortened(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A value in an address: everything but unreserved characters
/// percent-encoded.
fn in_address(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A value inside a JSON string: its text escaped as JSON escapes it.
fn in_json(s: &str) -> String {
    let quoted = serde_json::Value::String(s.to_owned()).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// How a body's values are written: in a form, in JSON, or as they are.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Form,
    Json,
    Plain,
}

impl Engine {
    /// The parts written out, each value as `encode` writes it; and as a
    /// note writes them, a person's words as the placeholder.
    fn written(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        parts: &[TextPart],
        encode: impl Fn(&str) -> String,
    ) -> (String, String) {
        let mut out = String::new();
        let mut noted = String::new();
        for p in parts {
            match p {
                TextPart::Text { text } => {
                    out.push_str(text);
                    noted.push_str(text);
                }
                TextPart::Expr { .. } => {
                    let (v, n) = self.render_noted(home, now, key, std::slice::from_ref(p));
                    if v == n {
                        noted.push_str(&encode(&v));
                    } else {
                        noted.push_str(&n);
                    }
                    out.push_str(&encode(&v));
                }
            }
        }
        (out, noted)
    }

    /// Runs a `web_request` step: sends it, or says what it would send.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn web_request(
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
        let Do::WebRequest {
            service,
            method,
            path: address,
            headers,
            body,
            content_type,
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
            service,
            fired.as_ref().map(|(d, p)| (d.as_str(), p.as_str())),
            WEB_REQUEST,
        )
        .and_then(|v| v.into_iter().next().ok_or_else(|| "no web service".to_owned()));
        let (device, part) = match part {
            Ok(x) => x,
            Err(why) => return self.not_requested(home, now, key, fi, t, step, path, i, why),
        };
        self.begin_sink(key);
        let (addr, addr_noted) = match address {
            Some(a) => self.written(home, now, key, a, in_address),
            None => (String::new(), String::new()),
        };
        let ctype = content_type
            .clone()
            .unwrap_or_else(|| "application/json".to_owned());
        let shape = if ctype.contains("json") {
            Shape::Json
        } else if ctype.contains("x-www-form-urlencoded") {
            Shape::Form
        } else {
            Shape::Plain
        };
        let written = body.as_ref().map(|b| match shape {
            Shape::Json => self.written(home, now, key, b, in_json),
            Shape::Form => self.written(home, now, key, b, in_address),
            Shape::Plain => self.written(home, now, key, b, str::to_owned),
        });
        let (text, text_noted) = match written {
            Some((t, n)) => (Some(t), Some(n)),
            None => (None, None),
        };
        let mut lines = Vec::new();
        let mut words = Vec::new();
        for h in headers {
            let (v, n) = self.render_noted(home, now, key, &h.value);
            if v != n && !words.iter().any(|w| w == "headers") {
                words.push("headers".to_owned());
            }
            let v = v.replace(['\r', '\n'], " ");
            lines.push(format!("{}: {}", h.name, v.trim()));
        }
        if addr != addr_noted {
            words.push("path".to_owned());
        }
        if text != text_noted {
            words.push("body".to_owned());
        }
        let texts: Vec<&str> = std::iter::once(addr.as_str())
            .chain(text.as_deref())
            .chain(lines.iter().map(String::as_str))
            .collect();
        if let Some(why) = self.calendar_sink(home, key, &texts, super::calendar::Sink::Away) {
            return self.not_requested(home, now, key, fi, t, step, path, i, why);
        }
        if addr.chars().count() > MAX_PATH {
            let why = format!(
                "the address is {} characters long with its values, at most {MAX_PATH}",
                addr.chars().count()
            );
            return self.not_requested(home, now, key, fi, t, step, path, i, why);
        }
        if text.as_ref().is_some_and(|b| b.chars().count() > MAX_BODY) {
            let why = format!("the body is longer than {MAX_BODY} characters with its values");
            return self.not_requested(home, now, key, fi, t, step, path, i, why);
        }
        let sent = match &text_noted {
            Some(b) => format!(
                "{method} «{}» with «{}»",
                shortened(&addr_noted, TRACED),
                shortened(b, TRACED)
            ),
            None => format!("{method} «{}»", shortened(&addr_noted, TRACED)),
        };
        if self.is_dry(key) || self.replay {
            let pretended = self
                .runs
                .get(&key)
                .and_then(|r| r.pretend_steps.get(&step.id).cloned());
            if let (Some(super::StepPretend::Answer(a)), Some(run)) = (pretended, self.runs.get_mut(&key)) {
                if let Some(v) = into {
                    run.vars.insert(v.clone(), Val::Text(a.clone()));
                }
                let note = format!(
                    "would send {device} {part} {sent}; pretended: answered «{}»",
                    shortened(&a, TRACED)
                );
                self.trace_end(key, t, now, "answered", Some(note));
                return Flow::Next;
            }
            if let (Some(v), Some(run)) = (into, self.runs.get_mut(&key)) {
                run.vars.remove(v);
            }
            let note = format!("would send {device} {part} {sent}; nothing was sent");
            self.trace_end(key, t, now, "dry", Some(note));
            return Flow::Next;
        }
        self.trace_note(key, t, format!("sent {sent}"));
        let mut args = BTreeMap::new();
        args.insert("method".to_owned(), Data::Text(method.to_ascii_lowercase()));
        args.insert("path".to_owned(), Data::Text(addr));
        if let Some(b) = text {
            args.insert("body".to_owned(), Data::Text(b));
            args.insert("content_type".to_owned(), Data::Text(ctype));
        }
        if !lines.is_empty() {
            args.insert("headers".to_owned(), Data::Text(lines.join("\n")));
        }
        let timeout_ms = timeout
            .as_ref()
            .and_then(doc::Dur::ms)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(0, MAX_COMMAND_TIMEOUT_MS);
        let cmd = Cmd {
            device,
            part,
            capability: WEB_REQUEST.to_owned(),
            command: REQUEST.to_owned(),
            args,
            words,
        };
        let stop = step.on_failure == Some(doc::OnFailure::Stop);
        self.send(home, now, key, fi, t, vec![cmd], true, timeout_ms, stop, false)
    }

    /// The request could not be sent: the step failed, and its `failed`
    /// steps run before `on_failure` applies.
    #[allow(clippy::too_many_arguments)]
    fn not_requested(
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
        let lane = matches!(&step.what, Do::WebRequest { failed: Some(e), .. } if !e.is_empty());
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

    /// The outcome of a request: a confirmed one puts its answer's body in
    /// the variable `into`, when the step names one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take_web_answer(
        &mut self,
        home: &dyn Home,
        now: i64,
        key: u64,
        fi: u16,
        t: Option<usize>,
        ops: &mut [OpState],
        worst: Outcome,
        into: Option<&str>,
    ) -> Outcome {
        if worst != Outcome::Confirmed {
            return worst;
        }
        let answer = ops.first().and_then(|o| o.answer.clone()).unwrap_or_default();
        self.trace_note(key, t, format!("answered «{}»", shortened(&answer, TRACED)));
        if let Some(v) = into {
            if let Some(run) = self.runs.get_mut(&key) {
                run.vars.insert(v.to_owned(), Val::Text(answer));
            }
            self.wake_on_var(home, now, key, fi, v);
        }
        Outcome::Confirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_for_where_they_go() {
        assert_eq!(in_address("Living room/21 °C"), "Living%20room%2F21%20%C2%B0C");
        assert_eq!(in_json("say \"hi\"\n"), "say \\\"hi\\\"\\n");
    }
}
