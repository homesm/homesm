//! Text messages (SMS) through the hub's LTE modem (`docs/modules/hub.md`,
//! "Text messages"): a channel for messages per phone number the person
//! adds, with the capability `messaging`; an answer by text message from
//! that number answers the latest message with buttons. The modem has a
//! device of its own with its signal.
//!
//! The part of the module that the switch `sms` turns on. While it is off
//! the module opens nothing of the modem.

pub mod at;
pub mod modem;
pub mod pdu;
pub mod port;

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::Reply;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, RpcError,
    SetupStep, Step, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::{FlowState, Module};
use modem::{FromModem, Job, Ready, ToModem};

pub const MODEM_DEVICE: &str = "lte_modem";
pub const MODEM_PART: &str = "modem";
pub const PART: &str = "main";
pub const CAPABILITY: &str = "messaging";
pub const FILE: &str = "sms.json";
/// Phone numbers, at most.
pub const MAX_CHANNELS: usize = 8;
/// Parts of one message, at most; a longer text is cut.
pub const MAX_PARTS: usize = 4;
/// Parts sent in any hour, all numbers together, at most.
pub const PARTS_PER_HOUR: usize = 40;
/// Messages with buttons remembered for their answers, and for how long.
const SENT_KEPT: usize = 50;
const SENT_AGE: Duration = Duration::from_secs(24 * 3600);
/// Messages from numbers that are no channel logged in any hour, at most.
const UNKNOWN_LOGGED: usize = 10;
/// The deadline of a command, at most, and of the set-up's first message.
const MAX_DEADLINE: Duration = Duration::from_secs(600);
const FIRST_DEADLINE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const FIRST_TEXT: &str = "HomeSM will send its messages here.";
/// The text a message marked important begins with: no emoji, so that a
/// Latin text stays in the GSM alphabet (160 characters a part, not 70).
const IMPORTANT: &str = "!! ";

/// A phone number messages go to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    /// In international form: `+` and digits.
    pub number: String,
    /// Also ring the number for important messages.
    #[serde(default)]
    pub ring: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub format: u32,
    #[serde(default)]
    pub channels: Vec<Channel>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            format: 1,
            channels: Vec::new(),
        }
    }
}

pub fn load(dir: &Path) -> Result<Store, String> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            let s: Store =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != 1 {
                return Err(format!(
                    "{FILE} is of format {}, which this version does not know",
                    s.format
                ));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

/// Written whole through a temporary file; readable by the module's user
/// only, since it holds phone numbers.
pub fn save(dir: &Path, s: &Store) -> std::io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, s, true)
}

/// A phone number as a person writes it, in international form: spaces,
/// dashes, dots and brackets are dropped, `00` becomes `+`.
pub fn number(input: &str) -> Result<String, String> {
    let s: String = input
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '.' | '(' | ')' | '/'))
        .collect();
    let s = match s.strip_prefix("00") {
        Some(rest) => format!("+{rest}"),
        None => s,
    };
    let digits = s
        .strip_prefix('+')
        .ok_or("Write the number with its country code, beginning with + (such as +44 7700 900123).")?;
    if !(7..=15).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("A phone number has 7 to 15 digits after the +.".into());
    }
    Ok(s)
}

/// Whether a sender is this number (`ours`, international): the same
/// digits, or, for a sender written the national way, its digits without
/// the leading zeros, at least seven, ending `ours`.
pub fn same_number(ours: &str, sender: &str) -> bool {
    let digits = |s: &str| -> String { s.chars().filter(char::is_ascii_digit).collect() };
    let (a, b) = (digits(ours), digits(sender));
    if a.is_empty() || b.is_empty() || b.len() != sender.trim_start_matches('+').len() {
        return false;
    }
    if sender.starts_with('+') {
        return a == b;
    }
    let national = b.trim_start_matches('0');
    national.len() >= 7 && a.ends_with(national)
}

/// A message as `send` gives it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub text: String,
    pub title: Option<String>,
    pub important: bool,
    pub buttons: Vec<String>,
    pub reference: Option<String>,
}

pub fn message(args: &BTreeMap<String, Data>) -> Result<Message, String> {
    let mut m = Message::default();
    let mut buttons: [Option<String>; 3] = [None, None, None];
    for (k, v) in args {
        let text = || {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{k} is a text"))
        };
        let long = |s: &str, max: usize| s.chars().count() > max;
        match k.as_str() {
            "text" => m.text = text()?,
            "title" => m.title = Some(text()?).filter(|t| !t.trim().is_empty()),
            "importance" => match v.as_str() {
                Some("high") => m.important = true,
                Some("low" | "normal") => {}
                _ => return Err("importance is low, normal or high".into()),
            },
            "reference" => m.reference = Some(text()?).filter(|r| !r.is_empty()),
            "button_1" | "button_2" | "button_3" => {
                let i = usize::from(k.as_bytes()[7] - b'1');
                buttons[i] = Some(text()?).filter(|b| !b.trim().is_empty());
            }
            other => return Err(format!("send takes no argument {other}")),
        }
        if let Some(s) = v.as_str() {
            let max = match k.as_str() {
                "text" => 4000,
                "title" => 200,
                "reference" => 60,
                _ => 40,
            };
            if long(s, max) {
                return Err(format!("{k} has at most {max} characters"));
            }
        }
    }
    if m.text.trim().is_empty() {
        return Err("the text is empty".into());
    }
    m.buttons = buttons.into_iter().flatten().collect();
    Ok(m)
}

/// The message as one text: the title (marked when important), the text,
/// the buttons numbered, cut to at most `MAX_PARTS` parts.
pub fn compose(m: &Message) -> String {
    let mark = if m.important { IMPORTANT } else { "" };
    let head = match &m.title {
        Some(t) => format!("{mark}{}\n", t.trim()),
        None => mark.to_owned(),
    };
    let tail = if m.buttons.is_empty() {
        String::new()
    } else {
        let b: Vec<String> = m
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| format!("[{}] {}", i + 1, b.trim()))
            .collect();
        format!("\n{}", b.join("  "))
    };
    pdu::fit(&head, m.text.trim(), &tail, MAX_PARTS)
}

/// Which button an answer is: its number or its label (in any case), else
/// 0 with the words.
pub fn answer(text: &str, buttons: &[String]) -> (u8, String) {
    let t = text.trim().trim_end_matches(['.', '!']);
    for (i, b) in buttons.iter().enumerate() {
        if t == (i + 1).to_string() || t.to_lowercase() == b.trim().to_lowercase() {
            return ((i + 1) as u8, b.clone());
        }
    }
    (0, text.trim().chars().take(400).collect())
}

fn hub_identifier(id: &str) -> Vec<Identifier> {
    vec![Identifier::new("vendor", format!("hub:{id}"))]
}

pub fn channel_device(c: &Channel, online: bool, name: Option<String>) -> Device {
    let ring = if c.ring {
        " Important ones also ring it for 20 seconds."
    } else {
        ""
    };
    Device::new(c.id.clone(), hub_identifier(&c.id), if online {
            Availability::Online
        } else {
            Availability::Offline
        }, vec![Part::new(PART, vec![PartCapability::new(CAPABILITY).with_features(&["replies"])])]).maker("SMS").model("Text messages through the hub's LTE modem").kind("message_channel").suggested_name(name.or_else(|| Some(format!("Text messages to {}", c.number)))).description(format!(
            "Text messages go to {} through the hub's LTE modem; an answer by text message from that number comes back.{ring}",
            c.number
        ))
}

pub fn modem_device(model: Option<&str>, online: bool) -> Device {
    Device::new(
        MODEM_DEVICE,
        hub_identifier(MODEM_DEVICE),
        if online {
            Availability::Online
        } else {
            Availability::Offline
        },
        vec![Part::new(MODEM_PART, vec![PartCapability::new("signal")]).label("LTE modem")],
    )
    .maker("SIMCom")
    .model(model.map_or_else(|| "A76xx LTE modem".to_owned(), |m| format!("{m} LTE modem")))
    .model_id(model.map(str::to_owned))
    .kind("other")
    .suggested_name("Hub LTE modem")
    .description("The hub's LTE modem, for text messages; online while it is registered on a mobile network.")
}

/// A message with buttons, kept for its answer.
#[derive(Debug, Clone)]
struct Sent {
    channel: String,
    reference: String,
    buttons: Vec<String>,
    at: Instant,
    answered: bool,
}

/// What the module keeps for text messages.
pub struct State {
    pub store: Store,
    pub broken: Option<String>,
    task: Option<(mpsc::Sender<ToModem>, tokio::task::JoinHandle<()>)>,
    pub status: Option<Result<Ready, String>>,
    sent: VecDeque<Sent>,
    hour: VecDeque<(Instant, usize)>,
    unknown_logged: VecDeque<Instant>,
    reference: u8,
    /// Messages handed to the modem's task and not ended yet: their
    /// operations, or the set-up flows waiting for them.
    pending: Vec<(Option<String>, Option<String>)>,
}

impl State {
    pub fn new(dir: &Path) -> State {
        let (store, broken) = match load(dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        State {
            store,
            broken,
            task: None,
            status: None,
            sent: VecDeque::new(),
            pending: Vec::new(),
            hour: VecDeque::new(),
            unknown_logged: VecDeque::new(),
            reference: homesm_base::ids::random(2)
                .bytes()
                .fold(0u8, |a, b| a.wrapping_add(b)),
        }
    }

    fn ready(&self) -> Option<&Ready> {
        self.status.as_ref().and_then(|s| s.as_ref().ok())
    }

    fn online(&self) -> bool {
        self.ready().is_some_and(|r| r.registered)
    }

    fn parts_this_hour(&mut self) -> usize {
        let now = Instant::now();
        while self
            .hour
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > HOUR)
        {
            self.hour.pop_front();
        }
        self.hour.iter().map(|(_, n)| n).sum()
    }

    /// The parts of a text to a number, within the hour's limit.
    fn parts(&mut self, number: &str, text: &str) -> Result<Vec<pdu::Part>, RpcError> {
        self.reference = self.reference.wrapping_add(1);
        let parts = pdu::submit(number, text, self.reference, pdu::VALIDITY_24H)
            .map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?;
        if self.parts_this_hour() + parts.len() > PARTS_PER_HOUR {
            return Err(RpcError::new(
                code::LIMIT,
                format!("the hub sends at most {PARTS_PER_HOUR} text messages an hour, and has sent them"),
            ));
        }
        Ok(parts)
    }

    fn hand_over(&mut self, job: Job) -> Result<(), RpcError> {
        let n = job.parts.len();
        let Some((tx, _)) = &self.task else {
            return Err(RpcError::new(code::NOT_READY, "text messages are turned off"));
        };
        let full = || {
            RpcError::new(
                code::LIMIT,
                format!("{} messages are waiting for the modem already", modem::QUEUE),
            )
        };
        if self.pending.len() >= modem::QUEUE {
            return Err(full());
        }
        let key = (job.op.clone(), job.flow.clone());
        tx.try_send(ToModem::Send(Box::new(job))).map_err(|_| full())?;
        self.pending.push(key);
        self.hour.push_back((Instant::now(), n));
        Ok(())
    }
}

/// The set-up flow's form for a number.
pub fn number_step(note: Option<&str>) -> Step {
    Step::form(
        "Add a phone number",
        Some(note.map_or_else(
            || "Messages go to it as text messages through the hub's LTE modem, also while the internet is down. Answer one with the number or the word of a button.".to_owned(),
            crate::sentence,
        )),
        json!({
            "type": "object",
            "required": ["number"],
            "order": ["number", "name", "ring"],
            "properties": {
                "number": {
                    "type": "string", "title": "Phone number", "minLength": 7, "maxLength": 24,
                    "description": "With its country code, such as +44 7700 900123"
                },
                "name": {
                    "type": "string", "title": "Name", "maxLength": 60,
                    "description": "Such as Amy's phone; you can change it later"
                },
                "ring": {
                    "type": "boolean", "title": "Also ring it for important messages", "default": false,
                    "description": "After an important message, the hub calls the number and hangs up after 20 seconds, without sound, so that the phone rings. If it is answered, the call costs what a call costs."
                }
            }
        }),
    )
}

impl Module {
    pub(crate) fn sms_config(&self) -> modem::Config {
        modem::Config {
            port: self.places.modem.clone(),
            sys: "/sys".into(),
            dev: "/dev".into(),
            pin: self.hw.pin.clone(),
        }
    }

    fn sms_announce(&self) {
        let online = self.sms.online();
        let model = self.sms.ready().and_then(|r| r.model.clone());
        self.notifier.device(modem_device(model.as_deref(), online));
        for c in &self.sms.store.channels {
            self.notifier
                .device(channel_device(c, online, self.names.get(&c.id).cloned()));
        }
    }

    /// Starts or stops text messages as the switch says, after it was `was`.
    pub(crate) fn sms_apply(&mut self, was: bool, pin_changed: bool) {
        let on = self.hw.sms;
        if was == on && !(on && pin_changed) {
            return;
        }
        self.sms_stop(if on {
            "text messages were started again with the SIM's new PIN"
        } else {
            "text messages were turned off"
        });
        if was && !on {
            self.notifier.removed(MODEM_DEVICE);
            for c in std::mem::take(&mut self.sms.store.channels) {
                self.notifier.removed(&c.id);
                self.names.remove(&c.id);
            }
            self.sms.sent.clear();
            self.sms.status = None;
            self.sms_save();
            return;
        }
        if on {
            if was {
                self.sms.status = None;
            }
            self.sms_resume();
            self.sms_announce();
        }
    }

    /// Stops the modem's task while the set-up flow tries the modem.
    pub(crate) fn sms_pause(&mut self) {
        self.sms_stop("text messages were started again while the modem was tried");
    }

    /// Stops the modem's task; the messages it had not sent yet fail with `why`.
    fn sms_stop(&mut self, why: &str) {
        if let Some((_, task)) = self.sms.task.take() {
            task.abort();
        }
        for (op, flow) in std::mem::take(&mut self.sms.pending) {
            self.sms_ended(op, flow, Err(why.to_owned()));
        }
    }

    /// How a message ended: its operation's outcome, or the set-up flow's next step.
    fn sms_ended(&mut self, op: Option<String>, flow: Option<String>, result: Result<String, String>) {
        self.sms.pending.retain(|p| *p != (op.clone(), flow.clone()));
        if let Some(op) = &op {
            self.notifier.operation(match &result {
                Ok(evidence) => Operation::new(op, OpState::Confirmed).evidence(evidence.clone()),
                Err(e) => Operation::new(op, OpState::Failed).error(e.clone()),
            });
        }
        if let Some(flow) = flow {
            self.sms_first_sent(flow, result.map(drop));
        }
    }

    /// Starts the modem's task again when text messages are on and it is
    /// not running.
    pub(crate) fn sms_resume(&mut self) {
        if self.hw.sms && self.sms.task.is_none() {
            let (tx, rx) = mpsc::channel(modem::QUEUE);
            let t = modem::Task::new(self.sms_config(), self.notifier.clone(), self.notes_tx.clone());
            self.sms.task = Some((tx, tokio::spawn(t.run(rx))));
        }
    }

    /// Whether the SIM waits for its PIN, so that the switches' form asks.
    pub(crate) fn sms_needs_pin(&self) -> bool {
        self.hw.sms
            && matches!(&self.sms.status, Some(Err(why)) if why.starts_with("the SIM asks for its PIN") || why.starts_with("the SIM did not take its PIN"))
    }

    fn sms_save(&self) {
        if self.sms.broken.is_some() {
            return;
        }
        if let Err(e) = save(&self.dir, &self.sms.store) {
            tracing::warn!("writing {FILE} failed: {e}");
        }
    }

    /// What the health says of text messages: ready (`Ok`), or why not.
    pub(crate) fn sms_health(&self) -> Option<Result<String, String>> {
        if !self.hw.sms {
            return None;
        }
        if let Some(b) = &self.sms.broken {
            return Some(Err(format!(
                "{b}; fix or remove the file, then restart the module"
            )));
        }
        Some(match &self.sms.status {
            None => Err("the modem is being started".into()),
            Some(Err(why)) => Err(why.clone()),
            Some(Ok(r)) if !r.registered => Err("the modem is not registered on a mobile network".into()),
            Some(Ok(r)) => match r.full {
                Some((used, total)) => Err(format!(
                    "the SIM's message memory is full ({used} of {total}), so no text message can arrive: delete some in a phone"
                )),
                None => Ok(match &r.operator {
                    Some(o) => format!("on {o}"),
                    None => "registered".to_owned(),
                }),
            },
        })
    }

    pub(crate) fn sms_note(&mut self, n: FromModem) {
        match n {
            FromModem::Status(s) => {
                if !self.hw.sms {
                    return;
                }
                let before = self.sms.online();
                let model = self.sms.ready().and_then(|r| r.model.clone());
                self.sms.status = Some(s);
                let after = self.sms.online();
                let now = self.sms.ready().and_then(|r| r.model.clone());
                if now.is_some() && model != now {
                    self.notifier.device(modem_device(now.as_deref(), before));
                }
                if before != after {
                    let a = if after {
                        Availability::Online
                    } else {
                        Availability::Offline
                    };
                    // Offline, their readings become unavailable.
                    self.notifier.availability(MODEM_DEVICE, a);
                    for c in &self.sms.store.channels {
                        self.notifier.availability(&c.id, a);
                    }
                }
            }
            FromModem::PinRefused => {
                self.hw.pin = None;
                self.save_hw();
            }
            FromModem::Received { from, numeric, text } => self.sms_received(&from, numeric, &text),
            // A task stopped meanwhile had its messages failed already.
            FromModem::Ended { op, flow, result } => {
                if self.sms.pending.contains(&(op.clone(), flow.clone())) {
                    self.sms_ended(op, flow, result);
                }
            }
        }
    }

    fn sms_received(&mut self, from: &str, numeric: bool, text: &str) {
        let channel = self
            .sms
            .store
            .channels
            .iter()
            .find(|c| numeric && same_number(&c.number, from))
            .map(|c| c.id.clone());
        let Some(channel) = channel else {
            let now = Instant::now();
            let log = &mut self.sms.unknown_logged;
            while log.front().is_some_and(|t| now.duration_since(*t) > HOUR) {
                log.pop_front();
            }
            if log.len() < UNKNOWN_LOGGED {
                log.push_back(now);
                tracing::info!(
                    "text messages: one of {} characters from {from}, which is no channel's number, was deleted",
                    text.chars().count()
                );
            }
            return;
        };
        let now = Instant::now();
        let open = self
            .sms
            .sent
            .iter_mut()
            .rev()
            .find(|s| s.channel == channel && now.duration_since(s.at) < SENT_AGE);
        let Some(s) = open.filter(|s| !s.answered) else {
            tracing::info!("text messages: an answer from {from} to no open message was deleted");
            return;
        };
        s.answered = true;
        let (button, words) = answer(text, &s.buttons);
        let mut data = BTreeMap::new();
        data.insert("button".to_owned(), Data::Number(f64::from(button)));
        data.insert("text".to_owned(), Data::Text(words));
        data.insert("by".to_owned(), Data::Text(from.to_owned()));
        data.insert("reference".to_owned(), Data::Text(s.reference.clone()));
        self.notifier
            .event(&channel, PART, CAPABILITY, "answered", Some(data));
        tracing::info!("text messages: {channel} answered with button {button}");
    }

    /// A command to a phone number's channel.
    pub(crate) fn sms_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let _ = reply.send(self.sms_send(p));
    }

    fn sms_send(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let c = self
            .sms
            .store
            .channels
            .iter()
            .find(|c| c.id == p.device)
            .cloned()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if p.part != PART || p.capability != CAPABILITY || p.command != "send" {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("a phone number takes only {CAPABILITY}.send on its part {PART}"),
            ));
        }
        let m = message(&p.args).map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let parts = self.sms.parts(&c.number, &compose(&m))?;
        let now = Instant::now();
        self.sms.hand_over(Job {
            op: Some(p.op.clone()),
            flow: None,
            number: c.number.clone(),
            parts,
            deadline: now + Duration::from_millis(p.deadline_ms).min(MAX_DEADLINE),
            ring: m.important && c.ring,
            done: 0,
            tries: 0,
            not_before: now,
        })?;
        if let Some(reference) = m.reference
            && !m.buttons.is_empty()
        {
            if self.sms.sent.len() >= SENT_KEPT {
                self.sms.sent.pop_front();
            }
            self.sms.sent.push_back(Sent {
                channel: c.id,
                reference,
                buttons: m.buttons,
                at: now,
                answered: false,
            });
        }
        Ok(())
    }

    /// Removes a phone number's channel, or turns text messages off for the
    /// modem's device. `None` when the device is none of them.
    pub(crate) fn sms_remove(&mut self, id: &str) -> Option<Result<(), RpcError>> {
        if id == MODEM_DEVICE {
            let was = self.hw.sms;
            if !was {
                self.notifier.removed(id);
                return Some(Ok(()));
            }
            self.hw.sms = false;
            self.hw.pin = None;
            self.save_hw();
            self.sms_apply(was, false);
            return Some(Ok(()));
        }
        let before = self.sms.store.channels.len();
        self.sms.store.channels.retain(|c| c.id != id);
        if self.sms.store.channels.len() == before {
            return None;
        }
        self.sms.sent.retain(|s| s.channel != id);
        self.names.remove(id);
        self.sms_save();
        self.notifier.removed(id);
        tracing::info!("removed {id}");
        Some(Ok(()))
    }

    pub(crate) fn sms_setup_start(&mut self) -> SetupStep {
        let error = |title: &str, text: String| {
            SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(title, Some(text)),
            )
        };
        if !self.hw.sms {
            return error(
                "Text messages are off",
                "Turn them on first under \"Choose the hub's light ring, buzzer, buttons and modem\".".into(),
            );
        }
        if let Some(why) = &self.sms.broken {
            return error("The phone numbers cannot be read", why.clone());
        }
        if self.sms.store.channels.len() >= MAX_CHANNELS {
            return error(
                "No more phone numbers",
                format!("The hub sends text messages to at most {MAX_CHANNELS} numbers."),
            );
        }
        let flow_id = self.open(FlowState::SmsNumber);
        SetupStep::new(flow_id, number_step(None))
    }

    pub(crate) fn sms_number_answer(
        &mut self,
        flow_id: &str,
        input: &serde_json::Map<String, Value>,
    ) -> Step {
        let n = match number(&crate::text(input, "number")) {
            Ok(n) => n,
            Err(e) => return number_step(Some(&e)),
        };
        if self.sms.store.channels.iter().any(|c| same_number(&c.number, &n)) {
            return number_step(Some(&format!("{n} gets text messages already.")));
        }
        let name = crate::text(input, "name");
        if name.chars().count() > 60 {
            return number_step(Some("A name has up to 60 characters."));
        }
        let ring = input.get("ring").and_then(Value::as_bool).unwrap_or(false);
        if let Some(Err(why)) = &self.sms.status {
            return number_step(Some(&format!("The modem cannot send now: {why}.")));
        }
        let parts = match self.sms.parts(&n, FIRST_TEXT) {
            Ok(p) => p,
            Err(e) => return number_step(Some(&format!("{}.", e.message))),
        };
        let now = Instant::now();
        if let Err(e) = self.sms.hand_over(Job {
            op: None,
            flow: Some(flow_id.to_owned()),
            number: n.clone(),
            parts,
            deadline: now + FIRST_DEADLINE,
            ring: false,
            done: 0,
            tries: 0,
            not_before: now,
        }) {
            return number_step(Some(&format!("{}.", e.message)));
        }
        let step = crate::waiting(
            format!("Sending a text message to {n}"),
            Some(format!("It says \"{FIRST_TEXT}\" and may take up to a minute.")),
        );
        self.set_state(
            flow_id,
            FlowState::SmsSending {
                number: n,
                name: Some(name).filter(|s| !s.is_empty()),
                ring,
            },
        );
        step
    }

    fn sms_first_sent(&mut self, flow_id: String, result: Result<(), String>) {
        let Some(FlowState::SmsSending { number, name, ring }) =
            self.flows.get(&flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let step = match result {
            Err(why) => {
                self.set_state(&flow_id, FlowState::SmsNumber);
                Step::error(
                    "The text message could not be sent",
                    Some(crate::sentence(&format!("{why}."))),
                )
            }
            Ok(()) if self.sms.store.channels.len() >= MAX_CHANNELS || !self.hw.sms => {
                self.flows.remove(&flow_id);
                Step::error(
                    "The number was not kept",
                    Some("Text messages were turned off, or the hub has its most numbers.".into()),
                )
            }
            Ok(()) => {
                self.flows.remove(&flow_id);
                let id = format!("sms_{}", homesm_base::ids::random(6));
                let c = Channel {
                    id: id.clone(),
                    number: number.clone(),
                    ring,
                };
                if let Some(n) = name {
                    self.names.insert(id.clone(), n);
                }
                self.notifier.device(channel_device(
                    &c,
                    self.sms.online(),
                    self.names.get(&id).cloned(),
                ));
                self.sms.store.channels.push(c);
                self.sms_save();
                tracing::info!("text messages: added {id}");
                Step::done(
                    format!("Text messages go to {number}"),
                    Some("The phone got the first one. Choose the number on the Notifications page to get your notifications there, or send to it from a rule.".into()),
                )
            }
        };
        self.notifier.setup_updated(SetupStep::new(flow_id, step));
    }

    pub(crate) fn sms_sending_step(number: &str) -> Step {
        crate::waiting(
            format!("Sending a text message to {number}"),
            Some("The modem has not said yet whether the network took it.".into()),
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn args(v: &[(&str, &str)]) -> BTreeMap<String, Data> {
        v.iter()
            .map(|(k, v)| ((*k).to_owned(), Data::Text((*v).to_owned())))
            .collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(number("+44 7700 900-123").unwrap(), "+447700900123");
        assert_eq!(number("0044 (7700) 900 123").unwrap(), "+447700900123");
        assert!(number("040 123 456").unwrap_err().contains("country code"));
        assert!(number("+12").is_err());
        assert!(same_number("+447700900123", "+447700900123"));
        assert!(!same_number("+447700900123", "+447700900124"));
        assert!(same_number("+447700900123", "07700900123"));
        assert!(!same_number("+447700900123", "Telekom"));
    }

    #[test]
    fn a_message_from_send() {
        let m = message(&args(&[
            ("text", "Smoke in the kitchen."),
            ("title", "Smoke"),
            ("importance", "high"),
            ("button_2", "Ignore"),
            ("button_1", "Call"),
            ("reference", "n_1"),
        ]))
        .unwrap();
        assert_eq!(m.buttons, ["Call", "Ignore"]);
        assert_eq!(
            compose(&m),
            "!! Smoke\nSmoke in the kitchen.\n[1] Call  [2] Ignore"
        );
        assert_eq!(pdu::coding(&compose(&m)), pdu::Coding::Gsm7);
        assert!(message(&args(&[("text", "")])).is_err());
        assert!(message(&args(&[("text", "x"), ("colour", "red")])).is_err());
        assert!(message(&args(&[("text", "x"), ("importance", "urgent")])).is_err());
        let long = "y".repeat(4001);
        assert!(message(&args(&[("text", &long)])).is_err());
        // A long text is cut to four parts.
        let m = message(&args(&[("text", &"слово ".repeat(600))])).unwrap();
        assert_eq!(pdu::parts_needed(&compose(&m)), MAX_PARTS);
    }

    #[test]
    fn answers() {
        let b = vec!["Done".to_owned(), "Remind me later".to_owned()];
        assert_eq!(answer(" 2 ", &b), (2, "Remind me later".into()));
        assert_eq!(answer("done.", &b), (1, "Done".into()));
        assert_eq!(answer("3", &b), (0, "3".into()));
        assert_eq!(answer("Not now", &b), (0, "Not now".into()));
    }

    #[test]
    fn the_file() {
        let dir = std::env::temp_dir().join(format!("homesm-hub-sms-{}", homesm_base::ids::random(6)));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).unwrap(), Store::default());
        let s = Store {
            format: 1,
            channels: vec![Channel {
                id: "sms_a".into(),
                number: "+447700900123".into(),
                ring: true,
            }],
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn devices() {
        let c = Channel {
            id: "sms_a".into(),
            number: "+447700900123".into(),
            ring: false,
        };
        let d = channel_device(&c, true, None);
        assert_eq!(d.kind.as_deref(), Some("message_channel"));
        assert_eq!(d.parts[0].capabilities[0].capability, CAPABILITY);
        assert_eq!(
            d.suggested_name.as_deref(),
            Some("Text messages to +447700900123")
        );
        let m = modem_device(Some("A7670E-LASE"), false);
        assert_eq!(m.availability, Availability::Offline);
        assert_eq!(m.parts[0].capabilities[0].capability, "signal");
    }
}
