//! A voice from ElevenLabs: text to speech with the person's own API key.
//! The account's voices are read at set-up and once a day
//! (`GET /v2/voices`); `speech.speak` asks for a clip (`POST
//! /v1/text-to-speech/<voice>`, MP3 at 64 kbit/s, the model Eleven
//! Multilingual v2), which the module keeps and serves on this machine
//! ([`crate::clips`]); the same text in the same voice asked again while
//! its clip is kept is not asked again.

use homesm_base::time::{DAY, MINUTE, now_ms};
use homesm_base::{Cause, Data};
use homesm_modkit::Reply;
use homesm_protocol::{
    Choice, CommandParams, Limits, OpState, Operation, Part, PartCapability, RpcError, SetupStep, Step, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::clips::{self, Kept};
use crate::store::{Cached, Key, Service, What};
use crate::{FlowState, Job, MAX_FRESH, Module, Purpose, REFUSED, http, text, waiting};

pub const CAPABILITY: &str = "speech";
/// The model: one voice speaks some thirty languages, the language read
/// from the text.
pub const MODEL: &str = "eleven_multilingual_v2";
pub const MODEL_NAME: &str = "Eleven Multilingual v2";
/// MP3 at 44.1 kHz and 64 kbit/s, which every plan has: speech sounds
/// clear, and a minute is 480 KB.
pub const FORMAT: &str = "mp3_44100_64";
pub const KBPS: u32 = 64;
/// The header the key travels in.
pub const KEY_HEADER: &str = "xi-api-key";
/// The largest list of voices taken (one voice is about 2 KB).
pub const VOICES_LIMIT: usize = 512 * 1024;
/// Voices kept of an account: the first page of the list.
pub const MAX_VOICES: usize = 100;
/// A voice's name, in characters.
pub const MAX_NAME: usize = 60;
/// What one clip says, at most, in characters.
pub const MAX_TEXT: usize = 1000;
/// Voices kept, as services.
pub const MAX_SERVICES: usize = 4;
/// The voices are read again this often.
pub const EVERY: i64 = DAY;
/// The longest a clip is waited for.
pub const SPEAK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const ACCEPT_AUDIO: &str = "audio/mpeg";

/// One of the account's voices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    /// What the service says of it: its kind, and its labels.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

#[derive(Deserialize)]
struct VoicesDoc {
    #[serde(default)]
    voices: Vec<VoiceDoc>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
struct VoiceDoc {
    voice_id: Option<String>,
    name: Option<String>,
    category: Option<String>,
    #[serde(default)]
    labels: Option<Map<String, Value>>,
}

/// A voice's id as ElevenLabs gives them: letters and digits.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The list of voices: `GET /v2/voices`, the first page of 100.
pub fn voices_path() -> &'static str {
    "/v2/voices?page_size=100"
}

/// Reads the list of voices: at most [`MAX_VOICES`], each with an id and a
/// name (cut to [`MAX_NAME`] characters, one used twice numbered); whether
/// the account has more.
pub fn parse_voices(body: &[u8]) -> Result<(Vec<Voice>, bool), String> {
    let d: VoicesDoc =
        serde_json::from_slice(body).map_err(|e| format!("the list of voices cannot be read: {e}"))?;
    let mut out: Vec<Voice> = Vec::new();
    let mut more = d.has_more;
    for v in d.voices {
        let (Some(id), Some(name)) = (v.voice_id, v.name) else {
            continue;
        };
        if !valid_id(&id) || out.iter().any(|o| o.id == id) {
            continue;
        }
        let clean: String = name
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let clean: String = clean.chars().take(MAX_NAME).collect();
        if clean.is_empty() {
            continue;
        }
        if out.len() >= MAX_VOICES {
            more = true;
            break;
        }
        // The same name twice: the second is numbered, so a step can name it.
        let mut name = clean.clone();
        let mut n = 2;
        while out.iter().any(|o| o.name == name) {
            name = format!("{clean} ({n})");
            n += 1;
        }
        let mut about: Vec<String> = Vec::new();
        if let Some(c) = v.category.filter(|c| !c.is_empty()) {
            about.push(c);
        }
        for k in ["gender", "age", "accent", "descriptive", "use_case"] {
            if let Some(s) = v
                .labels
                .as_ref()
                .and_then(|l| l.get(k))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                about.push(s.replace('_', " "));
            }
        }
        out.push(Voice {
            id,
            name,
            about: about.join(" · ").chars().take(120).collect(),
        });
    }
    Ok((out, more))
}

/// What ElevenLabs said went wrong: `detail.message`, a validation error's
/// `msg`, or the detail as text.
pub fn message(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let d = v.get("detail")?;
    let m = d
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| d.as_array()?.first()?.get("msg")?.as_str())
        .or_else(|| d.as_str())?;
    let m: String = m.chars().filter(|c| !c.is_control()).take(200).collect();
    (!m.is_empty()).then_some(m)
}

/// Why an answer of ElevenLabs is an error, in words.
pub fn refusal(status: u16, body: &[u8]) -> String {
    let why = message(body).map(|m| format!(": {m}")).unwrap_or_default();
    match status {
        401 => format!("ElevenLabs refused the key (HTTP 401){why}"),
        402 => format!("the ElevenLabs account has no credits left (HTTP 402){why}"),
        403 => format!("ElevenLabs does not let this key do it (HTTP 403){why}"),
        404 => format!("ElevenLabs does not know the voice (HTTP 404){why}"),
        400 | 422 => format!("ElevenLabs refused the text (HTTP {status}){why}"),
        429 => format!("ElevenLabs is busy, or the account's requests at once are used up (HTTP 429){why}"),
        s => format!("ElevenLabs answered HTTP {s}{why}"),
    }
}

/// The request for the list of voices.
pub fn voices_request(base: &str, key: &str, timeout: std::time::Duration) -> http::Request {
    http::Request::get(format!("{base}{}", voices_path()), VOICES_LIMIT)
        .header(KEY_HEADER, key)
        .timeout(timeout)
}

/// The request for a clip of `text` in a voice.
pub fn speak_request(
    base: &str,
    key: &str,
    voice: &str,
    text: &str,
    timeout: std::time::Duration,
) -> http::Request {
    http::Request::post(
        format!("{base}/v1/text-to-speech/{voice}?output_format={FORMAT}"),
        clips::MAX_CLIP,
    )
    .header(KEY_HEADER, key)
    .json(&json!({ "text": text, "model_id": MODEL }))
    .accept(ACCEPT_AUDIO)
    .timeout(timeout)
}

/// The clip a text in a voice makes, as it is kept.
fn clip_key(voice: &str, text: &str) -> String {
    format!("{voice}|{text}")
}

/// The device's maker, model, kind, description and parts.
pub(crate) fn device_of(
    name: &str,
    voices: Option<&[Voice]>,
) -> (String, &'static str, &'static str, String, Vec<Part>) {
    let mut options: Vec<String> = voices
        .unwrap_or_default()
        .iter()
        .map(|v| v.name.clone())
        .collect();
    if !options.iter().any(|o| o == name) {
        options.insert(0, name.to_owned());
    }
    let count = options.len();
    let description = format!(
        "Speaks with ElevenLabs' model {MODEL_NAME} in {count} voice{} of the account; {name} unless a step names another.",
        if count == 1 { "" } else { "s" }
    );
    let cap = PartCapability::new(CAPABILITY).with_limit("voice", Limits::new().options(options));
    (
        "ElevenLabs".into(),
        "Text to speech",
        "voice",
        description,
        vec![Part::new("main", vec![cap])],
    )
}

/// The waiting step while the key is tried.
fn asking() -> Step {
    waiting(
        "Asking ElevenLabs",
        Some("The key is tried and the account's voices are read.".into()),
    )
}

impl Module {
    /// The voices of a service, as last read.
    fn voices_of(&self, id: &str) -> Option<&[Voice]> {
        self.live.get(id)?.cached.voices.as_deref()
    }

    pub(crate) fn voice_device(
        &self,
        id: &str,
        name: &str,
    ) -> (String, &'static str, &'static str, String, Vec<Part>) {
        device_of(name, self.voices_of(id))
    }

    /// The form: a name and the key.
    pub(crate) fn voice_form(&self, note: Option<String>, values: &Map<String, Value>) -> Step {
        let given = values.get("name").filter(|v| !v.is_null()).cloned();
        Step::form(
            "A voice from ElevenLabs",
            Some(note.unwrap_or_else(|| {
                "ElevenLabs turns text into speech that the home's speakers say, in a voice of your account, in any of some thirty languages. It needs your own API key from elevenlabs.io (Developers, API keys) with the rights Text to Speech and Voices (read), and the internet; ElevenLabs counts the characters spoken against your plan. The next step lists your voices.".into()
            })),
            json!({
                "type": "object",
                "required": ["name", "key"],
                "order": ["name", "key"],
                "properties": {
                    "name": {"type": "string", "title": "Name", "minLength": 1, "maxLength": 60,
                             "default": given.unwrap_or_else(|| json!("Voice")), "description": "Such as Voice of the house"},
                    "key": {"type": "string", "title": "API key", "format": "password", "minLength": 1, "maxLength": 200,
                            "description": "Kept only in this module's data folder and sent only to ElevenLabs."}
                }
            }),
        )
    }

    /// Reads the form and tries the key: the voices are asked for.
    pub(crate) fn voice_try(&mut self, flow_id: &str, input: &Map<String, Value>) -> Result<Step, String> {
        let name = text(input, "name");
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Give it a name of up to 60 characters.".into());
        }
        let key = text(input, "key");
        if key.is_empty() || key.len() > 200 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Paste the API key as ElevenLabs shows it, without spaces.".into());
        }
        let job = Job {
            purpose: Purpose::VoiceSetup(flow_id.to_owned()),
            req: voices_request(&self.urls.voice, &key, std::time::Duration::from_secs(20)),
        };
        if self.jobs.try_send(job).is_err() {
            return Err("The module is busy with other requests; try again in a minute.".into());
        }
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = FlowState::VoiceChecking { name, key: Key(key) };
            f.at = Instant::now();
        }
        Ok(asking())
    }

    /// The answer to the set-up's list of voices: a choice of them, or what
    /// went wrong.
    pub(crate) fn on_voice_setup(&mut self, flow_id: &str, result: Result<http::Response, String>) {
        let Some(FlowState::VoiceChecking { name, key }) = self.flows.get(flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let fail = |title: &str, text: String| Err(Box::new(Step::error(title, Some(text))));
        let outcome: Result<Vec<Voice>, Box<Step>> = match result {
            Err(e) => fail(
                "ElevenLabs cannot be reached",
                format!("{e}. Check the internet connection and try again."),
            ),
            Ok(r) => match r.status {
                200 => match parse_voices(&r.body) {
                    Ok((v, _)) if !v.is_empty() => Ok(v),
                    Ok(_) => fail(
                        "No voices",
                        "The account has no voice to speak with. Add one on elevenlabs.io and try again."
                            .into(),
                    ),
                    Err(e) => fail("ElevenLabs answered strangely", format!("{}.", capitalised(&e))),
                },
                401 | 403 => fail(
                    "The key was refused",
                    format!(
                        "{}. Check the key and its rights (Text to Speech, Voices: read) on elevenlabs.io and try again.",
                        capitalised(&refusal(r.status, &r.body))
                    ),
                ),
                s => fail(
                    "ElevenLabs answered with an error",
                    format!("{}. Try again later.", capitalised(&refusal(s, &r.body))),
                ),
            },
        };
        let step = match outcome {
            Ok(voices) => {
                let step = choose(&voices);
                if let Some(f) = self.flows.get_mut(flow_id) {
                    f.state = FlowState::VoiceChoose { name, key, voices };
                    f.at = Instant::now();
                }
                step
            }
            Err(step) => {
                if let Some(f) = self.flows.get_mut(flow_id) {
                    f.state = FlowState::VoiceAgain;
                    f.at = Instant::now();
                }
                *step
            }
        };
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
    }

    /// The voice chosen: the device is added, with the voices as its first answer.
    pub(crate) fn voice_chosen(
        &mut self,
        flow_id: &str,
        name: String,
        key: Key,
        voices: Vec<Voice>,
        input: &Map<String, Value>,
    ) -> Step {
        let chosen = input.get("choice").and_then(Value::as_str).unwrap_or_default();
        let Some(v) = voices.iter().find(|v| v.id == chosen).cloned() else {
            return choose(&voices);
        };
        self.flows.remove(flow_id);
        let id = format!("voice_{}", homesm_base::ids::random(6));
        let s = Service {
            id: id.clone(),
            what: What::Voice {
                key,
                voice: v.id.clone(),
                name: v.name.clone(),
            },
        };
        self.store.services.push(s.clone());
        self.save();
        self.names.insert(id.clone(), name.clone());
        let count = voices.len();
        let cached = Cached {
            voices: Some(voices),
            ..Cached::default()
        };
        let next = now_ms() + EVERY;
        self.add_live(&s, cached, next);
        self.announce(&s);
        tracing::info!("added {id}");
        self.succeeded(&id, next);
        self.report_health();
        Step::done(
            format!("{name} added"),
            Some(format!(
                "It speaks in {}'s voice unless a step names another of the {count} voices of the account. A rule's step \"Say on a speaker\" uses it; its page has a box to try a sentence.",
                v.name
            )),
        )
    }

    /// The voices read again: the device's choice of them follows.
    pub(crate) fn on_voices(&mut self, id: &str, result: Result<http::Response, String>) {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => return self.failed(id, format!("ElevenLabs cannot be reached: {e}")),
        };
        match r.status {
            200 => match parse_voices(&r.body) {
                Ok((voices, _)) if !voices.is_empty() => {
                    let changed = self.voices_of(id) != Some(voices.as_slice());
                    let gone = match self.service(id).map(|s| &s.what) {
                        Some(What::Voice { voice, name, .. }) => {
                            (!voices.iter().any(|v| &v.id == voice)).then(|| name.clone())
                        }
                        _ => None,
                    };
                    if let Some(l) = self.live.get_mut(id) {
                        l.cached.voices = Some(voices);
                    }
                    self.succeeded(id, now + EVERY);
                    if changed && let Some(s) = self.service(id).cloned() {
                        self.announce(&s);
                    }
                    if let (Some(name), Some(l)) = (gone, self.live.get_mut(id)) {
                        l.problem = Some(format!(
                            "the voice {name} is no longer in the ElevenLabs account; remove this device and add it again with another"
                        ));
                    }
                }
                Ok(_) => self.failed(id, "the ElevenLabs account has no voices".into()),
                Err(e) => self.failed(id, format!("ElevenLabs: {e}")),
            },
            401 | 403 => self.held_off(
                id,
                format!(
                    "{}: remove this device and add it again with a valid key",
                    refusal(r.status, &r.body)
                ),
                REFUSED,
            ),
            429 => self.held_off(
                id,
                refusal(429, &r.body),
                r.retry_after_ms(now)
                    .unwrap_or(10 * MINUTE)
                    .clamp(MINUTE, MAX_FRESH),
            ),
            s => self.failed(id, refusal(s, &r.body)),
        }
    }

    /// `speak`: checked at once; a clip kept already is given again, else
    /// ElevenLabs is asked.
    pub(crate) fn voice_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let refuse = |c: i32, m: String| Err(RpcError::new(c, m));
        let Some(What::Voice { key, voice, name }) = self.service(&p.device).map(|s| s.what.clone()) else {
            let _ = reply.send(refuse(code::UNKNOWN_DEVICE, format!("no voice {}", p.device)));
            return;
        };
        if p.part != "main" {
            let _ = reply.send(refuse(
                code::UNKNOWN_DEVICE,
                format!("a voice has no part {}", p.part),
            ));
            return;
        }
        if p.capability != CAPABILITY || p.command != "speak" {
            let _ = reply.send(refuse(
                code::UNSUPPORTED_COMMAND,
                format!("a voice has no command {}.{}", p.capability, p.command),
            ));
            return;
        }
        if let Some(k) = p.args.keys().find(|k| !matches!(k.as_str(), "text" | "voice")) {
            let _ = reply.send(refuse(
                code::INVALID_ARGUMENTS,
                format!("speak has no argument {k}"),
            ));
            return;
        }
        let said = p
            .args
            .get("text")
            .and_then(Data::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if said.is_empty() || said.chars().count() > MAX_TEXT {
            let _ = reply.send(refuse(
                code::INVALID_ARGUMENTS,
                format!("speak needs a text of 1 to {MAX_TEXT} characters"),
            ));
            return;
        }
        let (voice_id, voice_name) = match p.args.get("voice") {
            None | Some(Data::Null) => (voice, name),
            Some(v) => {
                let asked = v.as_str().unwrap_or_default();
                match self
                    .voices_of(&p.device)
                    .and_then(|vs| vs.iter().find(|x| x.name == asked))
                {
                    Some(x) => (x.id.clone(), x.name.clone()),
                    None if asked == name => (voice, name),
                    None => {
                        let _ = reply.send(refuse(
                            code::INVALID_ARGUMENTS,
                            format!("the account has no voice {asked}"),
                        ));
                        return;
                    }
                }
            }
        };
        let chars = said.chars().count();
        let ck = clip_key(&voice_id, said);
        // The same text in the same voice, kept: no request.
        if let Some(k) = self.clips.find(&ck) {
            let _ = reply.send(Ok(()));
            self.notifier.operation(clip_made(
                &p.op,
                &k,
                format!(
                    "The same text in {voice_name}'s voice was spoken a short while ago: its clip of {:.1} s is used again, without asking ElevenLabs.",
                    k.duration
                ),
            ));
            return;
        }
        let timeout = SPEAK_TIMEOUT.min(std::time::Duration::from_millis(
            p.deadline_ms.saturating_sub(500).max(100),
        ));
        let job = Job {
            purpose: Purpose::Speak {
                op: p.op.clone(),
                clip: ck,
                chars,
                voice: voice_name,
                cause: p.cause.clone(),
            },
            req: speak_request(&self.urls.voice, &key.0, &voice_id, said, timeout),
        };
        let answer = if self.jobs.try_send(job).is_ok() {
            Ok(())
        } else {
            refuse(code::BUSY, "the module is busy with other requests".into())
        };
        let _ = reply.send(answer);
    }

    /// ElevenLabs' answer to `speak`: the clip kept and its address given,
    /// or the reason it was not made.
    pub(crate) fn on_speak(
        &mut self,
        op: &str,
        clip: &str,
        chars: usize,
        voice: &str,
        _cause: Cause,
        result: Result<http::Response, String>,
    ) {
        let o = match result {
            Err(e) => Operation::new(op, OpState::Failed).error(format!("ElevenLabs cannot be reached: {e}")),
            Ok(r) if r.status == 200 => {
                let mp3 = bytes::Bytes::from(r.body);
                let duration = clips::duration(&mp3, KBPS);
                match self.clips.keep(clip, mp3, duration) {
                    Ok(k) => clip_made(
                        op,
                        &k,
                        format!(
                            "ElevenLabs spoke {chars} characters in {voice}'s voice: a clip of {:.1} s, kept for {} minutes.",
                            k.duration,
                            clips::KEPT_FOR.as_secs() / 60
                        ),
                    ),
                    Err(e) => Operation::new(op, OpState::Failed)
                        .error(format!("ElevenLabs' clip cannot be used: {e}")),
                }
            }
            Ok(r) => Operation::new(op, OpState::Failed).error(refusal(r.status, &r.body)),
        };
        self.notifier.operation(o);
    }
}

/// A clip's outcome: its address and length as the command's result.
fn clip_made(op: &str, k: &Kept, evidence: String) -> Operation {
    Operation::new(op, OpState::Confirmed)
        .evidence(evidence)
        .result("clip", Data::Text(k.address.clone()))
        .result("duration", Data::Number(k.duration))
}

/// The choice of the account's voices.
fn choose(voices: &[Voice]) -> Step {
    Step::choice(
        "Which voice?",
        Some("It speaks in this voice unless a step names another. The device lists all of them.".into()),
        voices
            .iter()
            .map(|v| {
                let c = Choice::new(v.id.clone(), v.name.clone());
                if v.about.is_empty() {
                    c
                } else {
                    c.text(v.about.clone())
                }
            })
            .collect(),
    )
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The shape of `GET /v2/voices` in ElevenLabs' API reference, with
    /// voices of a premade and a cloned kind.
    const VOICES: &str = r#"{
      "voices": [
        { "voice_id": "21m00Tcm4TlvDq8ikWAM", "name": "Rachel", "category": "premade",
          "labels": { "accent": "american", "gender": "female", "age": "young", "descriptive": "calm", "use_case": "narrative_story" },
          "description": "", "preview_url": "https://storage.googleapis.com/x.mp3", "is_owner": false },
        { "voice_id": "pNInz6obpgDQGcFmaJgB", "name": "Adam", "category": "premade", "labels": { "gender": "male" } },
        { "voice_id": "Xb7hH8MSUJpSbSDYk0k2", "name": "  Grandma\tMila ", "category": "cloned", "labels": null },
        { "voice_id": "AAAAAAAAAAAAAAAAAAAA", "name": "Rachel", "category": "generated" },
        { "voice_id": "bad id!", "name": "Broken" },
        { "name": "No id" },
        { "voice_id": "21m00Tcm4TlvDq8ikWAM", "name": "Rachel again" }
      ],
      "has_more": false,
      "total_count": 7,
      "next_page_token": null
    }"#;

    #[test]
    fn the_accounts_voices() {
        let (v, more) = parse_voices(VOICES.as_bytes()).unwrap();
        assert!(!more);
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Rachel", "Adam", "Grandma Mila", "Rachel (2)"]);
        assert_eq!(
            v[0].about,
            "premade · female · young · american · calm · narrative story"
        );
        assert_eq!(v[2].about, "cloned");
        assert!(parse_voices(b"<html>").is_err());
        // More than a page: the first hundred, and that there are more.
        let many: Vec<Value> = (0..120)
            .map(|i| json!({ "voice_id": format!("v{i}"), "name": format!("Voice {i}") }))
            .collect();
        let (v, more) = parse_voices(
            json!({ "voices": many, "has_more": false })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(v.len(), MAX_VOICES);
        assert!(more);
    }

    #[test]
    fn what_elevenlabs_says_went_wrong() {
        let new = br#"{"detail":{"type":"authentication_error","code":"invalid_api_key","message":"Invalid API key","status":"invalid_api_key","request_id":"r1"}}"#;
        assert_eq!(message(new).as_deref(), Some("Invalid API key"));
        assert_eq!(
            refusal(401, new),
            "ElevenLabs refused the key (HTTP 401): Invalid API key"
        );
        let validation =
            br#"{"detail":[{"loc":["body","text"],"msg":"field required","type":"value_error.missing"}]}"#;
        assert_eq!(
            refusal(422, validation),
            "ElevenLabs refused the text (HTTP 422): field required"
        );
        assert_eq!(
            message(br#"{"detail":"Not Found"}"#).as_deref(),
            Some("Not Found")
        );
        assert_eq!(
            refusal(402, b""),
            "the ElevenLabs account has no credits left (HTTP 402)"
        );
        assert_eq!(refusal(503, b"oops"), "ElevenLabs answered HTTP 503");
    }

    #[test]
    fn the_requests() {
        let r = speak_request(
            "https://api.elevenlabs.io",
            "sk_SECRET",
            "21m00Tcm4TlvDq8ikWAM",
            "Hello",
            SPEAK_TIMEOUT,
        );
        assert_eq!(
            r.url,
            "https://api.elevenlabs.io/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM?output_format=mp3_44100_64"
        );
        assert_eq!(r.method, http::Method::POST);
        assert_eq!(r.accept, "audio/mpeg");
        let (ty, body) = r.body.clone().unwrap();
        assert_eq!(ty, "application/json");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            json!({ "text": "Hello", "model_id": "eleven_multilingual_v2" })
        );
        assert_eq!(r.headers, [("xi-api-key".to_owned(), "sk_SECRET".to_owned())]);
        assert!(!format!("{r:?}").contains("SECRET"), "the key is never shown");
        let v = voices_request("https://api.elevenlabs.io", "sk_SECRET", SPEAK_TIMEOUT);
        assert_eq!(v.url, "https://api.elevenlabs.io/v2/voices?page_size=100");
        assert!(!format!("{v:?}").contains("SECRET"));
    }

    #[test]
    fn the_device_lists_the_voices() {
        let (v, _) = parse_voices(VOICES.as_bytes()).unwrap();
        let (maker, model, kind, description, parts) = device_of("Adam", Some(&v));
        assert_eq!(
            (maker.as_str(), model, kind),
            ("ElevenLabs", "Text to speech", "voice")
        );
        assert!(
            description.contains("4 voices") && description.contains("Adam unless"),
            "{description}"
        );
        let cap = &parts[0].capabilities[0];
        assert_eq!(cap.capability, "speech");
        assert_eq!(
            cap.limits["voice"].options.as_deref().unwrap(),
            ["Rachel", "Adam", "Grandma Mila", "Rachel (2)"]
        );
        // Before the voices are read again, the chosen one is listed.
        let (_, _, _, _, parts) = device_of("Adam", None);
        assert_eq!(
            parts[0].capabilities[0].limits["voice"]
                .options
                .as_deref()
                .unwrap(),
            ["Adam"]
        );
    }
}
