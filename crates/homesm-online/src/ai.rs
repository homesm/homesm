//! An AI model with the person's own API key: Claude, Anthropic's, or
//! Gemini, Google's ([`crate::gemini`]). A device of
//! kind `ai_model` with one part, `main`, with `language_model`. A rule asks
//! it a question (`ask`, a prompt of at most 4,000 characters) and gets the
//! answer back as the command's result; nothing else from the home is sent.
//!
//! One request of Anthropic's Messages API per question (`POST /v1/messages`,
//! not streamed, at most 1,024 output tokens, effort `low`), from the
//! module's one request task. Every question costs the person money, so the
//! module bounds them: a few a minute, a daily limit the person chose, one
//! answer of at most 1,024 tokens, a time limit, and never a question sent
//! again by itself. A refused key, a model the account cannot use or an
//! account that cannot pay holds further questions off for a while, so
//! that they are not sent in vain; the device's values say what was used
//! today.

use std::collections::VecDeque;
use std::time::Duration;

use homesm_base::time::{HOUR, MINUTE, SECOND, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, Data};
use homesm_modkit::Reply;
use homesm_protocol::{
    CommandParams, OpState, Operation, Part, PartCapability, RpcError, SetupStep, Step, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::store::{Cached, Key, Service, What};
use crate::{FlowState, Job, Module, Purpose, http, text, waiting, when_text};

pub const CAPABILITY: &str = "language_model";
/// The models offered, the first the default: by id, with their names.
pub const MODELS: &[(&str, &str, &str)] = &[
    ("claude-haiku-5-5", "Claude Haiku 5.5", "fast, and costs least"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5", "more thorough"),
    (
        "claude-opus-5-5",
        "Claude Opus 5.5",
        "the most capable, and costs most",
    ),
];
/// The version of Anthropic's API the requests are written for.
pub const API_VERSION: &str = "2026-10-21";
/// The longest answer asked for, in tokens, its thinking included.
pub const MAX_TOKENS: u32 = 1024;
/// The largest answer read.
pub const BODY_LIMIT: usize = 256 * 1024;
/// Questions sent in any minute, at most.
pub const PER_MINUTE: usize = 5;
/// Questions a day: the fewest and the most a person may choose, and the default.
pub const DAILY: (u32, u32, u32) = (1, 1000, 50);
/// AI models the module keeps.
pub const MAX_MODELS: usize = 4;
/// The longest question, standing instructions and answer, in characters.
pub const MAX_PROMPT: usize = 4000;
pub const MAX_INSTRUCTIONS: usize = 500;
pub const MAX_ANSWER: usize = 1000;
/// `max_words` at most.
pub const MAX_WORDS: f64 = 300.0;
/// Questions of one AI model waiting for the request task, at most.
const MAX_WAITING: usize = 4;
/// The time one question may take, at most, and a set-up's first question.
const ASK_TIMEOUT: Duration = Duration::from_secs(45);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long further questions are held off after a refused key or a model
/// the account cannot use, after an account that cannot pay, and after a
/// 429 without `Retry-After`.
pub(crate) const HOLD_REFUSED: i64 = 6 * HOUR;
pub(crate) const HOLD_BILLING: i64 = 10 * MINUTE;
pub(crate) const HOLD_RATE: i64 = MINUTE;

/// Who makes the model, and so which service is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Maker {
    /// Claude, through Anthropic's Messages API.
    #[default]
    Anthropic,
    /// Gemini, through Google's Gemini API.
    Google,
}

impl Maker {
    pub fn company(self) -> &'static str {
        match self {
            Maker::Anthropic => "Anthropic",
            Maker::Google => "Google",
        }
    }
    /// The models' name, as the device's model.
    pub fn family(self) -> &'static str {
        match self {
            Maker::Anthropic => "Claude",
            Maker::Google => "Gemini",
        }
    }
    pub fn models(self) -> &'static [(&'static str, &'static str, &'static str)] {
        match self {
            Maker::Anthropic => MODELS,
            Maker::Google => crate::gemini::MODELS,
        }
    }
    pub fn is_anthropic(&self) -> bool {
        *self == Maker::Anthropic
    }
}

/// What was used on one day, kept in `cache.json` so that a restart does not
/// lift the daily limit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// The day counted, in days since 1970 on the machine's clock.
    pub day: i64,
    pub requests: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The last answer, as the value `answer` shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

/// What the module knows of an AI model while it runs, besides its usage.
#[derive(Debug, Default)]
pub(crate) struct Live {
    /// When its last questions were sent, the last minute's.
    sent: VecDeque<i64>,
    /// Questions waiting for the request task, or on their way.
    waiting: usize,
    /// No question is sent before this, and why.
    held: Option<(i64, String)>,
}

/// The machine's clock: days and midnights in its own time zone.
fn clock() -> TimeZone {
    crate::machine_zone()
        .and_then(|z| TimeZone::named(&z))
        .unwrap_or_else(TimeZone::utc)
}

pub(crate) fn model_name(id: &str) -> String {
    MODELS
        .iter()
        .chain(crate::gemini::MODELS)
        .find(|(m, _, _)| *m == id)
        .map_or_else(|| id.to_owned(), |(_, n, _)| (*n).to_owned())
}

fn model_choice((id, name, what): &(&str, &str, &str)) -> String {
    format!("{name} ({id}): {what}")
}

/// The model of a choice as the form offers it, or an id written alone.
fn model_from(maker: Maker, s: &str) -> Option<&'static str> {
    maker
        .models()
        .iter()
        .find(|m| model_choice(m) == s || m.0 == s)
        .map(|m| m.0)
}

/// What Claude is told before every question: how its answer is used, the
/// person's standing instructions, and how long the answer may be.
pub(crate) fn system(instructions: &str, max_words: Option<u32>) -> String {
    let mut s = String::from(
        "You answer one question for HomeSM, a home automation system. Your answer is shown on a screen, sent in a message or read aloud: answer in plain sentences, without Markdown, lists or a preamble.",
    );
    if !instructions.is_empty() {
        s.push_str("\n\n");
        s.push_str(instructions);
    }
    if let Some(n) = max_words {
        s.push_str(&format!("\n\nAnswer in at most {n} words."));
    }
    s
}

/// One question to Anthropic's Messages API. The key goes in a header and
/// the question in the body, neither of which is ever logged.
pub(crate) fn request(
    base: &str,
    key: &str,
    model: &str,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> http::Request {
    let body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "system": system,
        "messages": [{ "role": "user", "content": prompt }],
        "output_config": { "effort": "low" },
    });
    http::Request::post(format!("{base}/v1/messages"), BODY_LIMIT)
        .private()
        .header("x-api-key", key)
        .header("anthropic-version", API_VERSION)
        .json(&body)
        .timeout(timeout)
}

/// One question to the maker's service.
pub(crate) fn ask_request(
    urls: &crate::Urls,
    maker: Maker,
    key: &str,
    model: &str,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> http::Request {
    match maker {
        Maker::Anthropic => request(&urls.anthropic, key, model, system, prompt, timeout),
        Maker::Google => crate::gemini::request(&urls.gemini, key, model, system, prompt, timeout),
    }
}

/// The answer of the maker's service.
pub(crate) fn read_for(maker: Maker, result: Result<http::Response, String>, model: &str, now: i64) -> Got {
    match maker {
        Maker::Anthropic => read(result, model, now),
        Maker::Google => crate::gemini::read(result, model, now),
    }
}

/// An answer as the Messages API gives it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer {
    pub text: String,
    /// It stopped at its tokens' limit, or was longer than an answer is kept.
    pub cut: bool,
}

/// What one request gave: the tokens it was billed for, and the answer or
/// why there is none; `hold` holds further questions off that long.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Got {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub answer: Result<Answer, String>,
    pub hold: Option<i64>,
    /// The problem the module's health shows, when the person must act.
    pub problem: Option<String>,
}

/// Anthropic's own words for an error, at most 200 characters.
fn error_message(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let m = v["error"]["message"].as_str()?.trim();
    (!m.is_empty()).then(|| m.chars().take(200).collect())
}

/// Reads the answer to a request, by its status and its body.
pub(crate) fn read(result: Result<http::Response, String>, model: &str, now: i64) -> Got {
    let mut out = Got {
        input_tokens: 0,
        output_tokens: 0,
        answer: Err(String::new()),
        hold: None,
        problem: None,
    };
    let r = match result {
        Ok(r) => r,
        Err(e) => {
            out.answer = Err(format!("Anthropic cannot be reached: {e}"));
            return out;
        }
    };
    let words = || {
        error_message(&r.body)
            .map(|m| format!(": {m}"))
            .unwrap_or_default()
    };
    let name = model_name(model);
    out.answer = Err(match r.status {
        200 => return answered(&r.body, out),
        400 => format!("Anthropic refused the question (400){}", words()),
        401 => {
            let p =
                "Anthropic refused the API key (401): remove this AI model and add it again with a valid key"
                    .to_owned();
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        402 => {
            let p = format!("the Anthropic account cannot pay for questions (402){}", words());
            out.hold = Some(HOLD_BILLING);
            out.problem = Some(p.clone());
            p
        }
        403 => {
            let p = format!("Anthropic does not allow this key to ask {name} (403){}", words());
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        404 => {
            let p = format!(
                "Anthropic does not offer {name} ({model}) to this account (404): remove this AI model and add it again with another model"
            );
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        413 => "the question is too large for Anthropic (413)".to_owned(),
        429 => {
            out.hold = Some(r.retry_after_ms(now).unwrap_or(HOLD_RATE).clamp(SECOND, HOUR));
            format!("Anthropic asks for fewer questions (429){}", words())
        }
        529 => "Anthropic is overloaded (529); ask again later".to_owned(),
        s @ 500..=599 => format!("Anthropic had an error (HTTP {s}); ask again later"),
        s => format!("Anthropic answered HTTP {s}{}", words()),
    });
    out
}

fn answered(body: &[u8], mut out: Got) -> Got {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        out.answer = Err("Anthropic's answer cannot be read".into());
        return out;
    };
    let u = &v["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    out.input_tokens = n("input_tokens")
        .saturating_add(n("cache_creation_input_tokens"))
        .saturating_add(n("cache_read_input_tokens"));
    out.output_tokens = n("output_tokens");
    let stop = v["stop_reason"].as_str().unwrap_or_default();
    if stop == "refusal" {
        out.answer = Err("Claude declined to answer this question".into());
        return out;
    }
    // Thinking comes in blocks of its own: only the text is the answer.
    let text: Vec<&str> = v["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    let text = text.join("").trim().to_owned();
    if text.is_empty() {
        out.answer = Err(if stop == "max_tokens" {
            format!("Claude ran out of its {MAX_TOKENS} tokens before it answered")
        } else {
            "Claude's answer had no text".into()
        });
        return out;
    }
    let long = text.chars().count() > MAX_ANSWER;
    let text = if long {
        let mut t: String = text.chars().take(MAX_ANSWER - 1).collect();
        t.push('…');
        t
    } else {
        text
    };
    out.answer = Ok(Answer {
        text,
        cut: long || stop == "max_tokens",
    });
    out
}

/// The device's maker, model, kind, description and parts.
pub(crate) fn device_of(what: &What) -> (String, &'static str, &'static str, String, Vec<Part>) {
    let What::Ai {
        maker,
        model,
        daily_limit,
        ..
    } = what
    else {
        return (String::new(), "", "other", String::new(), Vec::new());
    };
    (
        maker.company().into(),
        maker.family(),
        "ai_model",
        format!(
            "{} ({model}) with your own API key, at most {daily_limit} questions a day. Only what a rule's question says is sent to {}.",
            model_name(model),
            maker.company()
        ),
        vec![Part::new("main", vec![PartCapability::new(CAPABILITY)])],
    )
}

/// The usage of today, a new day's when the one kept is older.
fn today(cached: &Cached, now: i64) -> Usage {
    let day = clock().local_day(now);
    match &cached.ai {
        Some(u) if u.day == day => u.clone(),
        other => Usage {
            day,
            answer: other.as_ref().and_then(|u| u.answer.clone()),
            ..Usage::default()
        },
    }
}

/// The values of an AI model now, and the midnight its counts start again.
pub(crate) fn values(what: &What, cached: &mut Cached, now: i64) -> (Vec<(&'static str, Option<Data>)>, i64) {
    let u = today(cached, now);
    cached.ai = Some(u.clone());
    let (model, limit) = match what {
        What::Ai {
            model, daily_limit, ..
        } => (model.clone(), *daily_limit),
        _ => (String::new(), 0),
    };
    let tz = clock();
    let midnight = tz.at_day_time(u.day + 1, 0);
    (
        vec![
            ("answer", Some(u.answer.map_or(Data::Null, Data::Text))),
            ("model", Some(Data::Text(model))),
            ("requests_today", Some(Data::Number(f64::from(u.requests)))),
            ("daily_limit", Some(Data::Number(f64::from(limit)))),
            ("input_tokens_today", Some(Data::Number(u.input_tokens as f64))),
            ("output_tokens_today", Some(Data::Number(u.output_tokens as f64))),
        ],
        midnight,
    )
}

/// Values given in the form, without the key, to show it again.
fn without_key(input: &Map<String, Value>) -> Map<String, Value> {
    input
        .iter()
        .filter(|(k, _)| k.as_str() != "key")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn refuse(c: i32, m: impl Into<String>) -> Result<(), RpcError> {
    Err(RpcError::new(c, m))
}

impl Module {
    pub(crate) fn ai_count(&self) -> Option<String> {
        let n = self
            .store
            .services
            .iter()
            .filter(|s| matches!(s.what, What::Ai { .. }))
            .count();
        (n >= MAX_MODELS).then(|| format!("The module keeps at most {MAX_MODELS} AI models."))
    }

    /// The form of the set-up: the key, the model, standing instructions
    /// and the daily limit. The key is never given back.
    pub(crate) fn ai_form(&self, maker: Maker, note: Option<String>, values: &Map<String, Value>) -> Step {
        let given = |k: &str| values.get(k).filter(|v| !v.is_null()).cloned();
        let models: Vec<String> = maker.models().iter().map(model_choice).collect();
        let (min, max, daily) = DAILY;
        let (company, family) = (maker.company(), maker.family());
        let intro = match maker {
            Maker::Anthropic => {
                "Rules can ask Claude, Anthropic's AI model, a question and use its answer: put it in a message, compare it, keep it. It needs your own Anthropic API key, from console.anthropic.com, and the internet; Anthropic charges your account for each question by its length. Only what a rule's question says is sent to Anthropic, values of the home included where the rule puts them in: HomeSM sends no list of devices, no names and nothing else."
            }
            Maker::Google => {
                "Rules can ask Gemini, Google's AI model, a question and use its answer: put it in a message, compare it, keep it. It needs your own Gemini API key, from Google AI Studio (aistudio.google.com), and the internet; Google charges your account for each question by its length, or counts it against the key's free allowance, under which Google may use what it is sent to improve its products. Only what a rule's question says is sent to Google, values of the home included where the rule puts them in: HomeSM sends no list of devices, no names and nothing else."
            }
        };
        Step::form(
            format!("{family}, an AI model"),
            Some(note.unwrap_or_else(|| intro.into())),
            json!({
                "type": "object",
                "required": ["name", "key", "model", "daily_limit"],
                "order": ["name", "key", "model", "instructions", "daily_limit"],
                "properties": {
                    "name": {"type": "string", "title": "Name", "minLength": 1, "maxLength": 60,
                             "default": given("name").unwrap_or_else(|| json!(family)), "description": format!("Such as {family}")},
                    "key": {"type": "string", "title": "API key", "format": "password", "minLength": 1, "maxLength": 300,
                            "description": format!("Kept only in this module's data folder and sent only to {company}.")},
                    "model": {"type": "string", "title": "Model", "enum": models,
                              "default": given("model").unwrap_or_else(|| json!(models.first().cloned().unwrap_or_default()))},
                    "instructions": {"type": "string", "title": "Standing instructions", "maxLength": MAX_INSTRUCTIONS,
                                     "default": given("instructions").unwrap_or_else(|| json!("")),
                                     "description": format!("Optional; told to {family} before every question, such as: Answer in one short sentence, in German.")},
                    "daily_limit": {"type": "integer", "title": "Questions a day at most", "minimum": min, "maximum": max,
                                    "default": given("daily_limit").unwrap_or(json!(daily)),
                                    "description": "Beyond it, questions fail until midnight. At most 5 are asked in any minute."}
                }
            }),
        )
    }

    /// Reads the form and asks Claude a first question, which tries the key
    /// and the model; its answer adds the device.
    pub(crate) fn ai_try(
        &mut self,
        maker: Maker,
        flow_id: &str,
        input: &Map<String, Value>,
    ) -> Result<Step, String> {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Give it a name of up to 60 characters.".into());
        }
        let key = text(input, "key");
        if key.is_empty() || key.len() > 300 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(match maker {
                Maker::Anthropic => "Paste the API key as the Anthropic Console shows it, without spaces.",
                Maker::Google => "Paste the API key as Google AI Studio shows it, without spaces.",
            }
            .into());
        }
        let model = model_from(maker, &text(input, "model")).ok_or("Choose a model from the list.")?;
        let instructions = text(input, "instructions");
        if instructions.chars().count() > MAX_INSTRUCTIONS
            || instructions.chars().any(|c| c.is_control() && c != '\n')
        {
            return Err(format!(
                "The standing instructions are at most {MAX_INSTRUCTIONS} characters of text."
            ));
        }
        let (min, max, _) = DAILY;
        let daily_limit = input
            .get("daily_limit")
            .and_then(Value::as_f64)
            .filter(|v| v.fract() == 0.0 && (f64::from(min)..=f64::from(max)).contains(v))
            .map(|v| v as u32)
            .ok_or("The questions a day are a whole number from 1 to 1,000.")?;
        let req = ask_request(
            &self.urls,
            maker,
            &key,
            model,
            &system(&instructions, Some(12)),
            "Say in a few words that you are ready to answer this home's questions.",
            CHECK_TIMEOUT,
        );
        let job = Job {
            purpose: Purpose::AiCheck(flow_id.to_owned()),
            req,
        };
        if self.jobs.try_send(job).is_err() {
            return Err("The module is busy with other requests; try again in a minute.".into());
        }
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = FlowState::AiChecking {
                name,
                what: What::Ai {
                    maker,
                    key: Key(key),
                    model: model.to_owned(),
                    instructions,
                    daily_limit,
                },
                values: without_key(input),
            };
            f.at = Instant::now();
        }
        Ok(checking(maker))
    }

    /// The answer to the set-up's first question: the device is added, or
    /// the person hears what went wrong.
    pub(crate) fn on_ai_check(&mut self, flow_id: &str, result: Result<http::Response, String>) {
        let Some(FlowState::AiChecking { name, what, values }) =
            self.flows.get(flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let What::Ai { maker, model, .. } = &what else {
            return;
        };
        let maker = *maker;
        let now = now_ms();
        let r = read_for(maker, result, model, now);
        let step = match &r.answer {
            Ok(a) => Step::done(
                format!("{name} added"),
                Some(format!(
                    "{} answered: «{}» Rules can now ask it with the step Ask the AI; each question costs, and only what the rule's question says is sent.",
                    model_name(model),
                    a.text
                )),
            ),
            Err(e) => Step::error(
                format!("{} did not answer", maker.family()),
                Some(format!(
                    "{}. Check the key and the model, then try again.",
                    capitalised(e)
                )),
            ),
        };
        if r.answer.is_ok() {
            self.flows.remove(flow_id);
            let id = format!("ai_{}", homesm_base::ids::random(6));
            let s = Service { id: id.clone(), what };
            let mut usage = today(&Cached::default(), now);
            usage.requests = 1;
            usage.input_tokens = r.input_tokens;
            usage.output_tokens = r.output_tokens;
            usage.answer = r.answer.as_ref().ok().map(|a| a.text.clone());
            let cached = Cached {
                fetched: now,
                ai: Some(usage),
                ..Cached::default()
            };
            self.store.services.push(s.clone());
            self.save();
            self.names.insert(id.clone(), name);
            self.add_live(&s, cached, now);
            self.announce(&s);
            tracing::info!("added {id}");
            self.succeeded_ai(&id);
            self.report_health();
        } else if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = FlowState::AiAgain { maker, values };
            f.at = Instant::now();
        }
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
    }

    /// The values of an AI model are new: saved and sent.
    fn succeeded_ai(&mut self, id: &str) {
        if let Some(l) = self.live.get_mut(id) {
            l.last_ok = Some(now_ms());
        }
        self.save_cache();
        self.publish(id);
    }

    /// `ask`: checked, counted and bounded at once, then sent.
    pub(crate) fn ai_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let answer = self.ai_ask(&p);
        let _ = reply.send(answer);
    }

    fn ai_ask(&mut self, p: &CommandParams) -> Result<(), RpcError> {
        let Some(What::Ai {
            maker,
            key,
            model,
            instructions,
            daily_limit,
        }) = self.service(&p.device).map(|s| s.what.clone())
        else {
            return refuse(code::UNKNOWN_DEVICE, format!("no device {}", p.device));
        };
        if p.part != "main" {
            return refuse(
                code::UNKNOWN_DEVICE,
                format!("an AI model has no part {}", p.part),
            );
        }
        if p.capability != CAPABILITY || p.command != "ask" {
            return refuse(
                code::UNSUPPORTED_COMMAND,
                format!("an AI model has no command {}.{}", p.capability, p.command),
            );
        }
        if let Some(k) = p
            .args
            .keys()
            .find(|k| !["prompt", "max_words", "tools"].contains(&k.as_str()))
        {
            return refuse(code::INVALID_ARGUMENTS, format!("ask has no argument {k}"));
        }
        let prompt = p
            .args
            .get("prompt")
            .and_then(Data::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let length = prompt.chars().count();
        if length == 0 || length > MAX_PROMPT {
            return refuse(
                code::INVALID_ARGUMENTS,
                format!("prompt is a question of 1 to {MAX_PROMPT} characters"),
            );
        }
        let max_words = match p.args.get("max_words") {
            None => None,
            Some(d) => match d.as_f64() {
                Some(n) if n.fract() == 0.0 && (1.0..=MAX_WORDS).contains(&n) => Some(n as u32),
                _ => {
                    return refuse(
                        code::INVALID_ARGUMENTS,
                        "max_words is a whole number from 1 to 300",
                    );
                }
            },
        };
        // The MCP servers it names, by the module's ids.
        let servers = self.mcp_servers_of(p)?;
        let now = now_ms();
        let live = self.ai.entry(p.device.clone()).or_default();
        if let Some((until, why)) = &live.held {
            if *until > now {
                let c = if why.contains("(429)") {
                    code::BUSY
                } else {
                    code::NOT_READY
                };
                return refuse(c, format!("{why}; it asks again from {}", when_text(*until)));
            }
            live.held = None;
        }
        while live.sent.front().is_some_and(|t| *t <= now - MINUTE) {
            live.sent.pop_front();
        }
        if live.sent.len() >= PER_MINUTE {
            return refuse(
                code::LIMIT,
                format!("{PER_MINUTE} questions were asked in the last minute, the most this AI model sends"),
            );
        }
        if live.waiting >= MAX_WAITING {
            return refuse(code::BUSY, "too many questions are waiting for an answer");
        }
        let Some(l) = self.live.get_mut(&p.device) else {
            return refuse(code::UNKNOWN_DEVICE, format!("no device {}", p.device));
        };
        let mut usage = today(&l.cached, now);
        if usage.requests >= daily_limit {
            return refuse(
                code::LIMIT,
                format!(
                    "{daily_limit} questions were asked today, the most this AI model sends in a day; it asks again from midnight"
                ),
            );
        }
        let timeout = Duration::from_millis(
            p.deadline_ms
                .saturating_sub(1000)
                .clamp(1000, ASK_TIMEOUT.as_millis() as u64),
        );
        let req = ask_request(
            &self.urls,
            maker,
            &key.0,
            &model,
            &system(&instructions, max_words),
            prompt,
            timeout,
        );
        // With MCP servers' tools: in a task of its own (ai_tools.rs), offered as
        // the model's maker offers them.
        if let Some(servers) = servers {
            let tx = self.mcp.tx.clone();
            let style = match maker {
                Maker::Anthropic => crate::ai_tools::Style::Claude,
                Maker::Google => crate::ai_tools::Style::Gemini,
            };
            crate::mcp_servers::ask_with_tools(tx, p, style, req, prompt, servers, now);
        } else {
            let job = Job {
                purpose: Purpose::Ask {
                    id: p.device.clone(),
                    op: p.op.clone(),
                    cause: p.cause.clone(),
                    asked: now,
                },
                req,
            };
            if self.jobs.try_send(job).is_err() {
                return refuse(code::BUSY, "the module is busy with other requests");
            }
        }
        // Counted as it is sent: a question may cost even when no answer comes.
        usage.requests += 1;
        l.cached.ai = Some(usage);
        l.cause = Some(p.cause.clone());
        if let Some(live) = self.ai.get_mut(&p.device) {
            live.sent.push_back(now);
            live.waiting += 1;
        }
        self.save_cache();
        self.publish(&p.device);
        Ok(())
    }

    /// Tokens billed for a question's rounds of tool calls, before its last
    /// answer's.
    pub(crate) fn add_tokens(&mut self, id: &str, input: u64, output: u64) {
        if let Some(l) = self.live.get_mut(id) {
            let mut usage = today(&l.cached, now_ms());
            usage.input_tokens = usage.input_tokens.saturating_add(input);
            usage.output_tokens = usage.output_tokens.saturating_add(output);
            l.cached.ai = Some(usage);
        }
    }

    /// The answer to a question: the values, then the command's outcome
    /// with the answer as its result.
    pub(crate) fn on_ask(
        &mut self,
        id: &str,
        op: &str,
        cause: Cause,
        asked: i64,
        result: Result<http::Response, String>,
    ) {
        let now = now_ms();
        if let Some(live) = self.ai.get_mut(id) {
            live.waiting = live.waiting.saturating_sub(1);
        }
        let Some(What::Ai {
            maker,
            model,
            daily_limit,
            ..
        }) = self.service(id).map(|s| s.what.clone())
        else {
            self.notifier
                .operation(Operation::new(op, OpState::Failed).error("the AI model was removed"));
            return;
        };
        let r = read_for(maker, result, &model, now);
        if let Some(ms) = r.hold
            && let (Some(live), Err(why)) = (self.ai.get_mut(id), &r.answer)
        {
            live.held = Some((now + ms, why.clone()));
        }
        let Some(l) = self.live.get_mut(id) else { return };
        let mut usage = today(&l.cached, now);
        usage.input_tokens = usage.input_tokens.saturating_add(r.input_tokens);
        usage.output_tokens = usage.output_tokens.saturating_add(r.output_tokens);
        if let Ok(a) = &r.answer {
            usage.answer = Some(a.text.clone());
            l.problem = None;
        } else if r.problem.is_some() {
            l.problem = r.problem.clone();
        }
        let (requests, input, output) = (usage.requests, r.input_tokens, r.output_tokens);
        l.cached.ai = Some(usage);
        l.cause = Some(cause);
        if r.answer.is_ok() {
            l.last_ok = Some(now);
        }
        self.save_cache();
        self.publish(id);
        self.report_health();
        let tools = self.mcp.note(op);
        let o = match r.answer {
            Ok(a) => {
                let secs = (now - asked).max(0) as f64 / 1000.0;
                let cut = if a.cut { " The answer was cut short." } else { "" };
                Operation::new(op, OpState::Confirmed)
                    .evidence(format!(
                        "{} answered in {secs:.1} s ({input} tokens asked, {output} answered); {requests} of {daily_limit} questions today.{cut}{tools}",
                        model_name(&model)
                    ))
                    .result("answer", Data::Text(a.text))
            }
            Err(e) => {
                tracing::warn!("{id}: {e}");
                Operation::new(op, OpState::Failed).error(e.chars().take(300).collect::<String>())
            }
        };
        self.notifier.operation(o);
    }
}

/// The waiting step while the set-up's first question is out.
pub(crate) fn checking(maker: Maker) -> Step {
    waiting(
        format!("Asking {}", maker.family()),
        Some("A first question tries the key and the model.".into()),
    )
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The readings of an AI model's values, for `publish`.
pub(crate) fn readings(
    id: &str,
    what: &What,
    cached: &mut Cached,
    now: i64,
    cause: Option<&Cause>,
) -> (Vec<homesm_protocol::Reading>, i64) {
    let (values, midnight) = values(what, cached, now);
    let readings = values
        .into_iter()
        .map(|(v, data)| {
            crate::reading(id, "main", CAPABILITY, v, data, homesm_base::Quality::Fresh).cause(cause.cloned())
        })
        .collect();
    (readings, midnight)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn response(status: u16, body: &str) -> Result<http::Response, String> {
        Ok(http::Response {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        })
    }

    #[test]
    fn a_question_is_written_as_the_messages_api_takes_it() {
        let r = request(
            "https://api.anthropic.com",
            "sk-ant-SECRET",
            "claude-haiku-5-5",
            &system("Answer in German.", Some(20)),
            "Is it warm outside? It is 21.5 °C.",
            Duration::from_secs(29),
        );
        assert_eq!(r.method, http::Method::POST);
        assert_eq!(r.url, "https://api.anthropic.com/v1/messages");
        assert!(r.private);
        assert_eq!(r.timeout, Duration::from_secs(29));
        assert!(
            r.headers
                .contains(&("anthropic-version".to_owned(), "2026-10-21".to_owned()))
        );
        assert!(
            r.headers
                .contains(&("x-api-key".to_owned(), "sk-ant-SECRET".to_owned()))
        );
        let (kind, body) = r.body.clone().unwrap();
        assert_eq!(kind, "application/json");
        let b: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(b["model"], "claude-haiku-5-5");
        assert_eq!(b["max_tokens"], 1024);
        assert_eq!(b["output_config"]["effort"], "low");
        assert_eq!(b["messages"][0]["role"], "user");
        assert_eq!(b["messages"][0]["content"], "Is it warm outside? It is 21.5 °C.");
        let sys = b["system"].as_str().unwrap();
        assert!(
            sys.contains("Answer in German.") && sys.ends_with("at most 20 words."),
            "{sys}"
        );
        // No sampling settings: the API refuses them.
        assert!(b.get("temperature").is_none() && b.get("top_p").is_none());
        // The key and the question are never in the request's description.
        let shown = format!("{r:?} {}", r.shown());
        assert!(!shown.contains("SECRET") && !shown.contains("warm"), "{shown}");
        assert_eq!(system("", None).matches("\n\n").count(), 0);
    }

    #[test]
    fn answers_and_their_tokens_are_read() {
        let body = r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5",
            "content":[{"type":"thinking","thinking":"","signature":"abc"},{"type":"text","text":" Yes, until early afternoon. "}],
            "stop_reason":"end_turn","usage":{"input_tokens":131,"output_tokens":58,"cache_read_input_tokens":0}}"#;
        let r = read(response(200, body), "claude-haiku-5-5", 0);
        assert_eq!((r.input_tokens, r.output_tokens), (131, 58));
        assert_eq!(
            r.answer,
            Ok(Answer {
                text: "Yes, until early afternoon.".into(),
                cut: false
            })
        );
        assert_eq!((r.hold, r.problem), (None, None));
        // Cut at its tokens: what came is the answer, marked.
        let body = r#"{"content":[{"type":"text","text":"It is"}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"output_tokens":1024}}"#;
        assert!(read(response(200, body), "m", 0).answer.unwrap().cut);
        // Thinking used every token: no answer, but the tokens are counted.
        let body = r#"{"content":[{"type":"thinking","thinking":""}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"output_tokens":1024}}"#;
        let r = read(response(200, body), "m", 0);
        assert_eq!(r.output_tokens, 1024);
        assert!(r.answer.unwrap_err().contains("ran out of its 1024 tokens"));
        // Declined.
        let body = r#"{"content":[],"stop_reason":"refusal","usage":{"input_tokens":9,"output_tokens":2}}"#;
        let r = read(response(200, body), "m", 0);
        assert_eq!(r.input_tokens, 9);
        assert!(r.answer.unwrap_err().contains("declined"));
        // A long answer is kept to its limit.
        let long = "word ".repeat(400);
        let body =
            json!({"content":[{"type":"text","text": long}],"stop_reason":"end_turn","usage":{}}).to_string();
        let a = read(response(200, &body), "m", 0).answer.unwrap();
        assert_eq!(a.text.chars().count(), MAX_ANSWER);
        assert!(a.cut && a.text.ends_with('…'));
        assert!(read(response(200, "<html>"), "m", 0).answer.is_err());
    }

    #[test]
    fn errors_are_not_asked_again_in_vain() {
        let err = |t: &str, m: &str| json!({"type":"error","error":{"type":t,"message":m}}).to_string();
        let r = read(
            response(401, &err("authentication_error", "invalid x-api-key")),
            "claude-haiku-5-5",
            0,
        );
        assert_eq!(r.hold, Some(HOLD_REFUSED));
        assert!(r.problem.unwrap().contains("API key"));
        let r = read(
            response(404, &err("not_found_error", "model: x")),
            "claude-opus-5-5",
            0,
        );
        assert!(
            r.answer
                .unwrap_err()
                .contains("Claude Opus 5.5 (claude-opus-5-5)")
        );
        assert_eq!(r.hold, Some(HOLD_REFUSED));
        let r = read(
            response(402, &err("billing_error", "credit balance is too low")),
            "m",
            0,
        );
        assert_eq!(r.hold, Some(HOLD_BILLING));
        assert!(r.answer.unwrap_err().ends_with("credit balance is too low"));
        // A question refused is not held off: the next may be fine.
        let r = read(
            response(400, &err("invalid_request_error", "prompt is too long")),
            "m",
            0,
        );
        assert_eq!((r.hold, r.problem.clone()), (None, None));
        assert!(r.answer.unwrap_err().contains("prompt is too long"));
        // Too many: as long as Retry-After says.
        let mut resp = http::Response {
            status: 429,
            headers: vec![("retry-after", "20".into())],
            body: err("rate_limit_error", "slow down").into_bytes(),
        };
        let r = read(Ok(resp.clone()), "m", 0);
        assert_eq!((r.hold, r.problem), (Some(20 * SECOND), None));
        resp.headers.clear();
        assert_eq!(read(Ok(resp), "m", 0).hold, Some(HOLD_RATE));
        // Overloaded or down: no hold, ask again later.
        for s in [500, 529] {
            let r = read(response(s, ""), "m", 0);
            assert_eq!((r.hold, r.problem.clone()), (None, None));
            assert!(r.answer.unwrap_err().contains("later"));
        }
        assert!(
            read(Err("timed out".into()), "m", 0)
                .answer
                .unwrap_err()
                .contains("cannot be reached")
        );
    }

    #[test]
    fn models_usage_and_the_form() {
        assert_eq!(
            model_from(Maker::Anthropic, "claude-haiku-5-5"),
            Some("claude-haiku-5-5")
        );
        assert_eq!(
            model_from(Maker::Anthropic, &model_choice(&MODELS[2])),
            Some("claude-opus-5-5")
        );
        assert_eq!(model_from(Maker::Anthropic, "gpt"), None);
        assert_eq!(
            model_from(Maker::Anthropic, "gemini-3.8-flash"),
            None,
            "each maker its own models"
        );
        assert_eq!(
            model_from(Maker::Google, "gemini-3.8-flash"),
            Some("gemini-3.8-flash")
        );
        assert_eq!(model_name("gemini-4-carbon"), "Gemini 4 Carbon");
        assert_eq!(model_name("claude-sonnet-5-5"), "Claude Sonnet 5.5");
        assert_eq!(model_name("claude-new"), "claude-new");
        let w = What::Ai {
            maker: Maker::Anthropic,
            key: Key("sk-ant-SECRET".into()),
            model: "claude-haiku-5-5".into(),
            instructions: String::new(),
            daily_limit: 50,
        };
        let (maker, model, kind, description, parts) = device_of(&w);
        assert_eq!((maker.as_str(), model, kind), ("Anthropic", "Claude", "ai_model"));
        assert!(
            description.contains("at most 50 questions a day"),
            "{description}"
        );
        assert!(!format!("{w:?} {description}").contains("SECRET"));
        assert_eq!(parts[0].capabilities[0].capability, CAPABILITY);
        let g = What::Ai {
            maker: Maker::Google,
            key: Key("AIza-SECRET".into()),
            model: "gemini-3.8-flash".into(),
            instructions: String::new(),
            daily_limit: 20,
        };
        let (maker, model, _, description, _) = device_of(&g);
        assert_eq!((maker.as_str(), model), ("Google", "Gemini"));
        assert!(
            description.contains("Gemini 3.8 Flash (gemini-3.8-flash)")
                && description.ends_with("sent to Google."),
            "{description}"
        );
        // Kept as before: a model without a maker is Claude; Gemini says so.
        let v = serde_json::to_value(&w).unwrap();
        assert!(v.get("maker").is_none(), "{v}");
        assert_eq!(serde_json::to_value(&g).unwrap()["maker"], "google");
        // A day's counts start again at the next day.
        let now = 1_794_470_400_000;
        let day = clock().local_day(now);
        let mut c = Cached {
            ai: Some(Usage {
                day: day - 1,
                requests: 50,
                input_tokens: 9,
                output_tokens: 9,
                answer: Some("Yes.".into()),
            }),
            ..Cached::default()
        };
        let (v, midnight) = values(&w, &mut c, now);
        assert!(midnight > now && midnight <= now + 25 * HOUR);
        let get = |k: &str| v.iter().find(|(n, _)| *n == k).unwrap().1.clone().unwrap();
        assert_eq!(get("requests_today"), Data::Number(0.0));
        assert_eq!(get("daily_limit"), Data::Number(50.0));
        assert_eq!(get("answer"), Data::Text("Yes.".into()));
        assert_eq!(c.ai.as_ref().unwrap().day, day);
        let mut input = Map::new();
        input.insert("key".into(), json!("sk-ant-SECRET"));
        input.insert("name".into(), json!("Claude"));
        assert_eq!(without_key(&input).keys().collect::<Vec<_>>(), ["name"]);
    }
}
