//! The set-up conversations:
//!
//! - `add`: a search of the network with the hello, a list of the remotes
//!   that answered with "Enter an address", then a sign-in to the one
//!   chosen; it ends with the remote added or with what went wrong.
//! - `learn`: which remote-controlled device (one learned before, or a new
//!   one: what it is, its name, which Broadlink sends it, whether its remote
//!   is infrared or radio), which button, then the button pressed on its
//!   remote (or its code given), as the hub module learns.
//! - `forget`: a learned button, or a whole remote-controlled device.
//! - `reconnect`: looks for a Broadlink by its MAC address and follows it to
//!   its new address.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::net::UdpSocket;
use tokio::time::Instant;

use crate::code::{self as bl, Band, Packet};
use crate::codes::{self, Code};
use crate::device::{Job, News, Phase, Reach, ToDevice};
use crate::link::{Failure, Link, mac_text};
use crate::models::{self, Climate};
use crate::packet::{self, Hello};
use crate::store::{Button, Radio, RcDevice, Remote, Signal};
use crate::{MAX_BUTTONS, MAX_DEVICES, MAX_RADIO, MAX_RAW, MAX_REMOTES, Module, api};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Devices kept from one search, at most.
const MAX_FOUND: usize = 64;
const MAX_ADDRESS: usize = 253;
const MAX_LABEL: usize = 30;
const MAX_NAME: usize = 60;
/// A code given as text, at most.
const MAX_CODE_TEXT: usize = 8000;
/// How often a search asks again while it listens.
const ASK_AGAIN: Duration = Duration::from_secs(1);

const KINDS: &[(&str, &str)] = &[
    ("tv", "TV"),
    ("air_conditioner", "Air conditioner"),
    ("fan", "Fan"),
    ("light", "Light"),
    ("speaker", "Speaker or sound system"),
    ("media_player", "Media player or TV box"),
    ("blind", "Blind, curtain or shutter"),
    ("garage_door", "Garage door"),
    ("gate", "Gate"),
    ("other", "Something else"),
];

fn kind_title(kind: &str) -> &'static str {
    match kind {
        "tv" => "TV",
        "air_conditioner" => "Air conditioner",
        "fan" => "Fan",
        "light" => "Light",
        "speaker" => "Speaker",
        "media_player" => "Media player",
        "blind" => "Blind",
        "garage_door" => "Garage door",
        "gate" => "Gate",
        _ => "Remote-controlled device",
    }
}

/// A Broadlink device that answered the hello.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub host: SocketAddr,
    pub hello: Hello,
}

/// Asks who is there: the hello to each target (the broadcast address),
/// again every second, and every answer for `wait`, each device once.
pub async fn search(targets: &[SocketAddr], wait: Duration) -> Vec<Found> {
    let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        tracing::warn!("no socket for the search");
        return Vec::new();
    };
    let _ = s.set_broadcast(true);
    let end = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    let mut buf = [0u8; 1024];
    let mut ask = Instant::now();
    while Instant::now() < end {
        if Instant::now() >= ask {
            let p = packet::hello(homesm_base::time::now_ms());
            for t in targets {
                if let Err(e) = s.send_to(&p, t).await {
                    tracing::debug!("the hello to {t}: {e}");
                }
            }
            ask = Instant::now() + ASK_AGAIN;
        }
        let until = ask.min(end);
        match tokio::time::timeout_at(until, s.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                if let Some(h) = packet::parse_hello(&buf[..n])
                    && !found.iter().any(|f| f.hello.mac == h.mac)
                    && found.len() < MAX_FOUND
                {
                    found.push(Found { host: from, hello: h });
                }
            }
            Ok(Err(_)) => tokio::time::sleep_until(until).await,
            Err(_) => {}
        }
    }
    found
}

/// Why a remote was not added, in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub title: String,
    pub text: String,
}

fn refusal(title: &str, text: String) -> Refusal {
    Refusal {
        title: title.into(),
        text,
    }
}

/// What a locked remote's person does.
pub fn locked_text(what: &str, ip: &str) -> String {
    format!(
        "{} at {ip} refuses to be controlled: it is locked in the Broadlink app. In the app, open the device, tap ⋯ at the top right, scroll down and turn off “Lock device”; then try again.",
        sentence(what)
    )
}

/// A remote ready to be added: signed in once.
#[derive(Debug, Clone, PartialEq)]
pub struct Probed {
    pub remote: Remote,
}

/// Asks the remote at `host` (with the hello when it was not found by the
/// search), then signs in.
pub async fn probe(
    host: SocketAddr,
    hello: Option<Hello>,
    wait: Duration,
    answer: Duration,
) -> Result<Probed, Refusal> {
    let ip = host.ip().to_string();
    let (host, hello) = match hello {
        Some(h) => (host, h),
        None => match search(&[host], wait).await.into_iter().next() {
            Some(f) => (f.host, f.hello),
            None => {
                return Err(refusal(
                    "No Broadlink answered",
                    format!(
                        "Nothing answered Broadlink's hello at {ip}. Check the address in your router's list of devices or in the Broadlink app (the device's properties)."
                    ),
                ));
            }
        },
    };
    let Some(model) = models::find(hello.devtype) else {
        return Err(refusal(
            "Not a Broadlink remote",
            format!(
                "The Broadlink device at {ip} (type 0x{:04x}) is not one of the RM remotes this module connects.",
                hello.devtype
            ),
        ));
    };
    let mut link = Link::new(host, hello.mac, model, answer);
    let what = format!("the {}", model.name);
    match link.session().await {
        Ok(_) => {}
        Err(Failure::Locked) => return Err(refusal("The remote is locked", locked_text(&what, &ip))),
        Err(e) => {
            return Err(refusal(
                "The remote was not added",
                format!(
                    "{} at {ip} answered, but signing in failed: {}.",
                    sentence(&what),
                    e.words()
                ),
            ));
        }
    }
    let firmware = link.firmware().await.ok();
    Ok(Probed {
        remote: Remote {
            id: api::remote_id(&hello.mac),
            mac: mac_text(&hello.mac),
            host: host.to_string(),
            devtype: hello.devtype,
            label: (!hello.name.is_empty()).then(|| hello.name.clone()),
            firmware,
            temperature: false,
            humidity: false,
        },
    })
}

pub enum Event {
    Found {
        flow: String,
        found: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Box<Result<Probed, Refusal>>,
    },
    /// A search for remotes that stopped answering.
    Relocated {
        found: Vec<Found>,
    },
    Reconnect {
        flow: String,
        device: String,
        remote: String,
        found: Vec<Found>,
        result: Option<Box<Result<Probed, Refusal>>>,
    },
}

#[derive(Debug, Clone)]
pub enum Target {
    Existing(String),
    New {
        kind: String,
        name: String,
        via: String,
        signal: Signal,
    },
}

#[derive(Debug, Clone)]
pub enum FlowState {
    Searching,
    Pick(Vec<Found>),
    Address,
    Connecting,
    Reconnecting,
    ReconnectAsk {
        device: String,
    },
    PickDevice,
    Kind,
    Name {
        kind: String,
    },
    Via {
        kind: String,
        name: String,
    },
    Signal {
        kind: String,
        name: String,
        via: String,
    },
    Button {
        target: Target,
    },
    Listening {
        target: Target,
        label: String,
        radio: bool,
        found: bool,
        khz: Option<u32>,
    },
    Learned {
        device: String,
        button: String,
        from_code: bool,
    },
    ForgetDevice,
    ForgetButton {
        device: String,
    },
    Ended(Step),
}

pub struct Flow {
    at: Instant,
    pub state: FlowState,
}

/// A text that begins with a capital letter.
pub fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A step that waits without a measure of how far it is (a press).
fn waiting(title: impl Into<String>, text: Option<String>) -> Step {
    let mut s = Step::progress(title, text, 0.0);
    s.progress = None;
    s
}

fn picked(input: &Map<String, Value>) -> Option<String> {
    input.get("choice").and_then(Value::as_str).map(str::to_owned)
}

fn text(input: &Map<String, Value>, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// A frequency in words: "433.92 MHz".
fn mhz(khz: u32) -> String {
    let m = f64::from(khz) / 1000.0;
    let s = format!("{m:.2}");
    format!("{} MHz", s.trim_end_matches('0').trim_end_matches('.'))
}

/// A radio button's band in words.
pub fn radio_words(r: &Radio) -> String {
    match r.frequency_khz {
        Some(k) => format!("{} radio", mhz(k)),
        None => Band::of(r.kind).map_or("radio", Band::words).to_owned(),
    }
}

/// What a learned button is, in words.
fn what_words(b: &Button, from_code: bool) -> String {
    let origin = if from_code { " from the code given" } else { "" };
    if let Some(r) = &b.radio {
        return format!(
            "It is a {} code of {} timings{origin}; it is sent as it was learned.",
            radio_words(r),
            b.raw.len()
        );
    }
    match &b.code {
        Some(c) => {
            let d = codes::describe(c);
            let article = if d.starts_with(['N', 'R']) { "an" } else { "a" };
            format!("It is {article} {d}{origin}.")
        }
        None => format!(
            "It is a code of {} timings{origin}, not one of the common kinds; it is sent as it was learned.",
            b.raw.len()
        ),
    }
}

impl Module {
    /// "the RM4 pro", "the RM4 pro “Garage”".
    pub(crate) fn named(&self, remote: &str) -> String {
        match self.devices.remotes.iter().find(|r| r.id == remote) {
            Some(r) => {
                let model = models::find(r.devtype).map_or("Broadlink", |m| m.name);
                match &r.label {
                    Some(l) => format!("the {model} “{l}”"),
                    None => format!("the {model}"),
                }
            }
            None => "the Broadlink".into(),
        }
    }

    pub(crate) fn remote_ip(&self, remote: &str) -> String {
        self.devices
            .remotes
            .iter()
            .find(|r| r.id == remote)
            .and_then(|r| r.host.parse::<SocketAddr>().ok())
            .map_or_else(String::new, |h| h.ip().to_string())
    }

    pub(crate) fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow, found } => {
                self.follow(&found);
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Searching))
                {
                    return;
                }
                let step = self.pick_step(&found, None);
                self.set_state(&flow, FlowState::Pick(found));
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Probed { flow, result } => {
                let step = match *result {
                    Ok(p) => self.add(p),
                    Err(r) => Step::error(r.title, Some(r.text)),
                };
                if self.flows.contains_key(&flow) {
                    self.set_state(&flow, FlowState::Ended(step.clone()));
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
            }
            Event::Relocated { found } => self.follow(&found),
            Event::Reconnect {
                flow,
                device,
                remote,
                found,
                result,
            } => {
                self.follow(&found);
                if !self.flows.contains_key(&flow) {
                    return;
                }
                let what = self.named(&remote);
                let step = match result.map(|b| *b) {
                    Some(Ok(p)) => {
                        let ip = p.remote.host.parse::<SocketAddr>().map_or(String::new(), |h| h.ip().to_string());
                        self.add(p);
                        self.flows.remove(&flow);
                        let s = Step::done(
                            format!("{} is back", sentence(&what)),
                            Some(format!("It answers at {ip}.")),
                        )
                        .device(device);
                        self.notifier.setup_updated(SetupStep::new(flow, s));
                        return;
                    }
                    Some(Err(r)) => self.again_step(&r.text),
                    None => self.again_step(&format!(
                        "{} did not answer. Check that it is plugged in and on the Wi-Fi (the Broadlink app reaches it); then search again.",
                        sentence(&what)
                    )),
                };
                self.set_state(&flow, FlowState::ReconnectAsk { device });
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    fn again_step(&self, text: &str) -> Step {
        Step::choice(
            "Not back yet",
            Some(text.to_owned()),
            vec![
                Choice::new("again", "Search again"),
                Choice::new("stop", "Stop").text("The module goes on trying to reach it by itself"),
            ],
        )
    }

    /// Adds a remote, or gives one already here its new address.
    fn add(&mut self, p: Probed) -> Step {
        let r = p.remote;
        let model = models::find(r.devtype);
        let title = match (&r.label, model) {
            (Some(l), Some(m)) => format!("{l} ({})", m.name),
            (None, Some(m)) => m.name.to_owned(),
            (Some(l), None) => l.clone(),
            (None, None) => "the Broadlink".to_owned(),
        };
        let ip = r
            .host
            .parse::<SocketAddr>()
            .map_or_else(|_| r.host.clone(), |h| h.ip().to_string());
        if let Some(had) = self.devices.remotes.iter_mut().find(|x| x.id == r.id) {
            had.host = r.host.clone();
            had.devtype = r.devtype;
            had.label = r.label.clone();
            if r.firmware.is_some() {
                had.firmware = r.firmware;
            }
            let stored = had.clone();
            self.save_devices();
            match (self.tasks.get(&r.id), r.host.parse::<SocketAddr>()) {
                (Some(h), Ok(host)) => {
                    let _ = h.control.try_send(ToDevice::Target(host));
                }
                (Some(_), Err(_)) => {}
                (None, _) => self.spawn(&stored),
            }
            return Step::done(
                format!("{title} is already here"),
                Some(format!("Its address is {ip} now.")),
            );
        }
        if self.devices.remotes.len() >= MAX_REMOTES {
            return Step::error(
                "The remote was not added",
                Some(format!(
                    "This module connects at most {MAX_REMOTES} Broadlink remotes."
                )),
            );
        }
        self.devices.remotes.push(r.clone());
        self.save_devices();
        self.spawn(&r);
        // Remote-controlled devices it sent before it was removed are back.
        for d in self.buttons.devices.clone() {
            if d.via == r.id {
                self.announce_rc(&d);
            }
        }
        tracing::info!("added {} at {}", r.id, r.host);
        let mut text = format!("Reached at {ip}. Learn its buttons with “Learn a button”.");
        if let Some(m) = model {
            text.push_str(if m.radio {
                " It learns infrared and 433 and 315 MHz radio buttons."
            } else {
                " It learns infrared buttons."
            });
            match m.climate {
                Climate::Cable => text.push_str(&format!(
                    " With the HTS2 cable sensor plugged in, its temperature and humidity are read every {} seconds.",
                    crate::device::INTERVAL.as_secs()
                )),
                Climate::Temperature => text.push_str(&format!(
                    " Its temperature is read every {} seconds.",
                    crate::device::INTERVAL.as_secs()
                )),
                Climate::Nothing => {}
            }
        }
        Step::done(format!("Added {title}"), Some(text))
    }

    fn pick_step(&self, found: &[Found], note: Option<&str>) -> Step {
        let mut others = 0;
        let mut choices = Vec::new();
        for f in found {
            let Some(m) = models::find(f.hello.devtype) else {
                others += 1;
                continue;
            };
            let id = api::remote_id(&f.hello.mac);
            let mut notes = Vec::new();
            let title = if f.hello.name.is_empty() {
                m.name.to_owned()
            } else {
                notes.push(m.name.to_owned());
                f.hello.name.clone()
            };
            notes.push(f.host.ip().to_string());
            if self.tasks.contains_key(&id) {
                notes.push("already added".into());
            }
            if f.hello.locked {
                notes.push("locked in the Broadlink app".into());
            }
            choices.push(Choice::new(id, title).text(notes.join(", ")));
        }
        let n = choices.len();
        choices.push(Choice::new("address", "Enter an address").text("For a remote that was not found"));
        let mut words = match n {
            0 => "No Broadlink remote answered on this network. A remote that is not on the Wi-Fi yet is set up in Broadlink's own app first, on this network; then search again.".to_owned(),
            1 => "One Broadlink remote answered.".to_owned(),
            n => format!("{n} Broadlink remotes answered."),
        };
        match others {
            0 => {}
            1 => words.push_str(" One other Broadlink device answered, which this module does not connect."),
            k => words.push_str(&format!(
                " {k} other Broadlink devices answered, which this module does not connect."
            )),
        }
        if let Some(n) = note {
            words = format!("{n} {words}");
        }
        Step::choice("Which remote?", Some(words), choices)
    }

    fn address_step(note: Option<&str>) -> Step {
        Step::form(
            "The remote's address",
            Some(note.map_or_else(
                || {
                    "Its IP address, as your router or the Broadlink app (the device's properties) shows it."
                        .to_owned()
                },
                str::to_owned,
            )),
            json!({
                "type": "object",
                "required": ["address"],
                "properties": {
                    "address": {
                        "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                        "description": "Such as 192.168.1.40"
                    }
                }
            }),
        )
    }

    pub(crate) fn open(&mut self, state: FlowState) -> String {
        let old: Vec<String> = self
            .flows
            .iter()
            .filter(|(_, f)| f.at.elapsed() >= FLOW_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for k in old {
            self.close(&k);
        }
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.close(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    /// Ends a conversation; a remote that learns for it stops.
    fn close(&mut self, flow: &str) {
        self.flows.remove(flow);
        self.stop_listening(flow);
    }

    fn stop_listening(&mut self, flow: &str) {
        let remotes: Vec<String> = self
            .listening
            .iter()
            .filter(|(_, f)| *f == flow)
            .map(|(r, _)| r.clone())
            .collect();
        for r in remotes {
            self.listening.remove(&r);
            if let Some(h) = self.tasks.get(&r) {
                let _ = h.control.try_send(ToDevice::StopLearning {
                    flow: flow.to_owned(),
                });
            }
        }
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    fn ended(flow: String, title: &str, text: Option<String>) -> SetupStep {
        SetupStep::new(flow, Step::error(title, text))
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let flow = p.flow.clone();
        if !["add", "learn", "forget", "reconnect"].contains(&flow.as_str()) {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {flow}: add, learn, forget, reconnect"),
            ));
        }
        let fresh = || format!("f_{}", homesm_base::ids::random(10));
        if let Some(why) = &self.broken {
            return Ok(Self::ended(
                fresh(),
                "The module's files cannot be read",
                Some(why.clone()),
            ));
        }
        match flow.as_str() {
            "add" => {
                let flow_id = self.open(FlowState::Searching);
                let tx = self.events_tx.clone();
                let targets = self.opts.search.clone();
                let wait = self.opts.discovery;
                let f = flow_id.clone();
                tokio::spawn(async move {
                    let found = search(&targets, wait).await;
                    let _ = tx.send(Event::Found { flow: f, found }).await;
                });
                Ok(SetupStep::new(
                    flow_id,
                    Step::progress(
                        "Looking for Broadlink remotes",
                        Some("Asking the network for a few seconds.".into()),
                        0.0,
                    ),
                ))
            }
            "learn" => {
                if self.devices.remotes.is_empty() {
                    return Ok(Self::ended(
                        fresh(),
                        "No Broadlink remote yet",
                        Some("Add a Broadlink remote first, with “Add a Broadlink remote”.".into()),
                    ));
                }
                if self.buttons.devices.is_empty() {
                    let flow_id = self.open(FlowState::Kind);
                    Ok(SetupStep::new(flow_id, Self::kind_step()))
                } else {
                    let flow_id = self.open(FlowState::PickDevice);
                    let step = self.pick_device_step("Which remote?", true);
                    Ok(SetupStep::new(flow_id, step))
                }
            }
            "forget" => {
                if self.buttons.devices.is_empty() {
                    return Ok(SetupStep::new(
                        fresh(),
                        Step::done(
                            "Nothing to forget",
                            Some("No buttons have been learned yet.".into()),
                        ),
                    ));
                }
                let flow_id = self.open(FlowState::ForgetDevice);
                let step = self.pick_device_step("Whose button?", false);
                Ok(SetupStep::new(flow_id, step))
            }
            _ => {
                let Some(device) = p.device_id().map(str::to_owned) else {
                    return Ok(Self::ended(
                        fresh(),
                        "Which device?",
                        Some("Reconnecting is started from the device that does not answer.".into()),
                    ));
                };
                let remote = self.remote_of(&device)?;
                let flow_id = self.open(FlowState::Reconnecting);
                let step = self.reconnect(&flow_id, &device, &remote);
                Ok(SetupStep::new(flow_id, step))
            }
        }
    }

    /// The Broadlink a device is, or is sent by.
    fn remote_of(&self, device: &str) -> Result<String, RpcError> {
        if self.devices.remotes.iter().any(|r| r.id == device) {
            return Ok(device.to_owned());
        }
        match self.buttons.devices.iter().find(|d| d.id == device) {
            Some(d) if self.devices.remotes.iter().any(|r| r.id == d.via) => Ok(d.via.clone()),
            Some(_) => Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "the Broadlink that sends it was removed; add it again",
            )),
            None => Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}"))),
        }
    }

    /// Looks for a remote by its MAC address, and signs in where it answers.
    fn reconnect(&mut self, flow_id: &str, device: &str, remote: &str) -> Step {
        let Some(r) = self.devices.remotes.iter().find(|r| r.id == remote).cloned() else {
            return Step::error("The remote is gone", None);
        };
        let mut targets = self.opts.search.clone();
        if let Ok(h) = r.host.parse::<SocketAddr>()
            && !targets.contains(&h)
        {
            targets.push(h);
        }
        let (tx, wait, answer) = (
            self.events_tx.clone(),
            self.opts.discovery,
            self.opts.device.answer,
        );
        let (flow, device, remote_id) = (flow_id.to_owned(), device.to_owned(), remote.to_owned());
        let mac = r.mac.clone();
        tokio::spawn(async move {
            let found = search(&targets, wait).await;
            let hit = found.iter().find(|f| mac_text(&f.hello.mac) == mac).cloned();
            let result = match hit {
                Some(f) => Some(Box::new(probe(f.host, Some(f.hello), wait, answer).await)),
                None => None,
            };
            let _ = tx
                .send(Event::Reconnect {
                    flow,
                    device,
                    remote: remote_id,
                    found,
                    result,
                })
                .await;
        });
        waiting(
            format!("Looking for {}", self.named(remote)),
            Some(format!(
                "Asking the network for it by its hardware address ({}).",
                r.mac
            )),
        )
    }

    fn connect(&mut self, flow_id: &str, host: SocketAddr, hello: Option<Hello>) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let tx = self.events_tx.clone();
        let (wait, answer) = (self.opts.discovery, self.opts.device.answer);
        let flow = flow_id.to_owned();
        tokio::spawn(async move {
            let result = Box::new(probe(host, hello, wait, answer).await);
            let _ = tx.send(Event::Probed { flow, result }).await;
        });
        Step::progress(
            "Connecting",
            Some(format!("Signing in to the remote at {}.", host.ip())),
            0.0,
        )
    }

    /// Connects to an address typed in, resolved in the task.
    fn connect_to(&mut self, flow_id: &str, address: String) -> Step {
        self.set_state(flow_id, FlowState::Connecting);
        let tx = self.events_tx.clone();
        let (wait, answer, port) = (self.opts.discovery, self.opts.device.answer, self.opts.port);
        let flow = flow_id.to_owned();
        let shown = address.clone();
        tokio::spawn(async move {
            let result = match resolve(&address, port).await {
                Some(host) => probe(host, None, wait, answer).await,
                None => Err(refusal(
                    "The remote was not added",
                    format!("{address} is not an address this machine can reach."),
                )),
            };
            let _ = tx
                .send(Event::Probed {
                    flow,
                    result: Box::new(result),
                })
                .await;
        });
        Step::progress("Connecting", Some(format!("Asking the remote at {shown}.")), 0.0)
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return Self::ended(
                flow_id,
                "This conversation has ended",
                Some("Start it again from the module's page.".into()),
            );
        };
        let input = &p.input;
        let step = match flow.state.clone() {
            FlowState::Searching => Step::progress(
                "Looking for Broadlink remotes",
                Some("Still looking.".into()),
                0.0,
            ),
            FlowState::Connecting => Step::progress("Connecting", Some("Still connecting.".into()), 0.0),
            FlowState::Ended(step) => step,
            FlowState::Pick(found) => match picked(input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    Self::address_step(None)
                }
                Some(c) => match found
                    .iter()
                    .find(|f| api::remote_id(&f.hello.mac) == c && models::find(f.hello.devtype).is_some())
                {
                    Some(f) => self.connect(&flow_id, f.host, Some(f.hello.clone())),
                    None => self.pick_step(&found, Some("Pick one of the list.")),
                },
                None => self.pick_step(&found, Some("Pick one of the list.")),
            },
            FlowState::Address => {
                let a = text(input, "address");
                if a.is_empty() || a.len() > MAX_ADDRESS || a.contains(char::is_whitespace) {
                    Self::address_step(Some("An address such as 192.168.1.40 is needed."))
                } else {
                    self.connect_to(&flow_id, a)
                }
            }
            FlowState::Reconnecting => waiting("Looking for the remote", Some("Still looking.".into())),
            FlowState::ReconnectAsk { device } => match picked(input).as_deref() {
                Some("again") => match self.remote_of(&device) {
                    Ok(remote) => {
                        self.set_state(&flow_id, FlowState::Reconnecting);
                        self.reconnect(&flow_id, &device, &remote)
                    }
                    Err(e) => {
                        self.flows.remove(&flow_id);
                        Step::error("The device cannot be reconnected", Some(e.message))
                    }
                },
                Some("stop") => {
                    self.flows.remove(&flow_id);
                    Step::done(
                        "Stopped",
                        Some("The module goes on trying to reach it by itself.".into()),
                    )
                }
                _ => self.again_step("Search again, or stop."),
            },
            FlowState::PickDevice => match picked(input) {
                Some(c) if c == "new" => {
                    self.set_state(&flow_id, FlowState::Kind);
                    Self::kind_step()
                }
                Some(c) if self.buttons.devices.iter().any(|d| d.id == c) => {
                    let target = Target::Existing(c);
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
                _ => self.pick_device_step("Which remote?", true),
            },
            FlowState::Kind => match picked(input) {
                Some(k) if KINDS.iter().any(|(id, _)| *id == k) => {
                    let step = Self::name_step(&k, None);
                    self.set_state(&flow_id, FlowState::Name { kind: k });
                    step
                }
                _ => Self::kind_step(),
            },
            FlowState::Name { kind } => {
                let name = text(input, "name");
                if name.is_empty() || name.chars().count() > MAX_NAME {
                    Self::name_step(&kind, Some("A name of up to 60 characters is needed."))
                } else if self.devices.remotes.len() == 1 {
                    let via = self.devices.remotes[0].id.clone();
                    self.after_via(&flow_id, kind, name, via)
                } else {
                    let step = self.via_step();
                    self.set_state(&flow_id, FlowState::Via { kind, name });
                    step
                }
            }
            FlowState::Via { kind, name } => match picked(input) {
                Some(v) if self.devices.remotes.iter().any(|r| r.id == v) => {
                    self.after_via(&flow_id, kind, name, v)
                }
                _ => self.via_step(),
            },
            FlowState::Signal { kind, name, via } => match picked(input).as_deref() {
                Some(s @ ("infrared" | "radio")) => {
                    let signal = if s == "radio" {
                        Signal::Radio
                    } else {
                        Signal::Infrared
                    };
                    let target = Target::New {
                        kind,
                        name,
                        via,
                        signal,
                    };
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
                _ => Self::signal_step(),
            },
            FlowState::Button { target } => self.button_answer(&flow_id, target, input),
            FlowState::Listening {
                target,
                label,
                radio,
                found,
                khz,
            } => self.listening_step(&target, &label, radio, found.then_some(khz)),
            FlowState::Learned {
                device,
                button,
                from_code,
            } => match picked(input).as_deref() {
                Some("another") => {
                    let target = Target::Existing(device);
                    let step = self.button_step(&target, None);
                    self.set_state(&flow_id, FlowState::Button { target });
                    step
                }
                Some("try") => {
                    let note = self.try_send(&device, &button);
                    self.learned_step(&device, &button, from_code, Some(&note))
                }
                Some("done") => {
                    self.flows.remove(&flow_id);
                    let name = self
                        .names
                        .get(&device)
                        .cloned()
                        .or_else(|| {
                            self.buttons
                                .devices
                                .iter()
                                .find(|d| d.id == device)
                                .map(|d| kind_title(&d.kind).to_owned())
                        })
                        .unwrap_or_else(|| "It".into());
                    Step::done(
                        format!("{name} is ready"),
                        Some("Its buttons are on its page, and rules can send them.".into()),
                    )
                }
                _ => self.learned_step(&device, &button, from_code, None),
            },
            FlowState::ForgetDevice => match picked(input) {
                Some(c) => match self.buttons.devices.iter().find(|d| d.id == c) {
                    Some(d) => {
                        let mut choices: Vec<Choice> = d
                            .buttons
                            .iter()
                            .map(|b| Choice::new(b.id.clone(), b.label.clone()))
                            .collect();
                        choices.push(Choice::new("all", "All of them").text("The device goes too"));
                        let step = Step::choice("Which button?", None, choices);
                        self.set_state(&flow_id, FlowState::ForgetButton { device: c });
                        step
                    }
                    None => self.pick_device_step("Whose button?", false),
                },
                None => self.pick_device_step("Whose button?", false),
            },
            FlowState::ForgetButton { device } => match picked(input) {
                Some(c) if c == "all" => {
                    self.flows.remove(&flow_id);
                    let _ = self.remove(&device);
                    Step::done(
                        "Forgotten",
                        Some("The device and all its buttons are gone.".into()),
                    )
                }
                Some(c) => {
                    self.flows.remove(&flow_id);
                    self.forget_button(&device, &c)
                }
                None => Step::error("Pick a button", None),
            },
        };
        SetupStep::new(flow_id, step)
    }

    fn after_via(&mut self, flow_id: &str, kind: String, name: String, via: String) -> Step {
        let radio = self
            .devices
            .remotes
            .iter()
            .find(|r| r.id == via)
            .and_then(|r| models::find(r.devtype))
            .is_some_and(|m| m.radio);
        if radio {
            self.set_state(flow_id, FlowState::Signal { kind, name, via });
            return Self::signal_step();
        }
        let target = Target::New {
            kind,
            name,
            via,
            signal: Signal::Infrared,
        };
        let step = self.button_step(&target, None);
        self.set_state(flow_id, FlowState::Button { target });
        step
    }

    fn kind_step() -> Step {
        Step::choice(
            "What does the remote control?",
            Some("The Broadlink learns its buttons; the device then works like any other.".into()),
            KINDS.iter().map(|(id, title)| Choice::new(*id, *title)).collect(),
        )
    }

    fn name_step(kind: &str, note: Option<&str>) -> Step {
        Step::form(
            "Its name",
            Some(note.unwrap_or("You can change it later.").into()),
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string", "title": "Name", "minLength": 1, "maxLength": MAX_NAME,
                        "default": kind_title(kind), "description": "Such as Living room TV"
                    }
                }
            }),
        )
    }

    fn via_step(&self) -> Step {
        let choices = self
            .devices
            .remotes
            .iter()
            .map(|r| {
                let mut notes = vec![self.remote_ip(&r.id)];
                match self.reach.get(&r.id) {
                    Some(Reach::Offline) => notes.push("does not answer".into()),
                    Some(Reach::Locked) => notes.push("locked in the Broadlink app".into()),
                    _ => {}
                }
                Choice::new(r.id.clone(), sentence(&self.named(&r.id))).text(notes.join(", "))
            })
            .collect();
        Step::choice(
            "Which Broadlink sends it?",
            Some("The one in the same room, where the device hears it.".into()),
            choices,
        )
    }

    fn signal_step() -> Step {
        Step::choice(
            "How does its remote send?",
            None,
            vec![
                Choice::new("infrared", "Infrared").text("Pointed at the device, like a TV's remote"),
                Choice::new("radio", "Radio, 433 or 315 MHz")
                    .text("Works through walls, like the remote of a gate, a blind or a ceiling fan"),
            ],
        )
    }

    fn device_title(&self, d: &RcDevice) -> String {
        let name = self
            .names
            .get(&d.id)
            .map(String::as_str)
            .unwrap_or_else(|| kind_title(&d.kind));
        let mut labels: Vec<&str> = d.buttons.iter().take(4).map(|b| b.label.as_str()).collect();
        if d.buttons.len() > 4 {
            labels.push("…");
        }
        format!("{name}: {}", labels.join(", "))
    }

    fn pick_device_step(&self, title: &str, with_new: bool) -> Step {
        let mut choices: Vec<Choice> = self
            .buttons
            .devices
            .iter()
            .map(|d| {
                let n = match d.buttons.len() {
                    1 => "1 button".to_owned(),
                    n => format!("{n} buttons"),
                };
                Choice::new(d.id.clone(), self.device_title(d))
                    .text(format!("{n}, through {}", self.named(&d.via)))
            })
            .collect();
        if with_new {
            choices.push(Choice::new("new", "Something new").text("A remote not learned yet"));
        }
        Step::choice(title, None, choices)
    }

    /// The Broadlink and the signal of a target.
    fn target_link(&self, target: &Target) -> Option<(String, Signal)> {
        match target {
            Target::Existing(id) => self
                .buttons
                .devices
                .iter()
                .find(|d| d.id == *id)
                .map(|d| (d.via.clone(), d.signal)),
            Target::New { via, signal, .. } => Some((via.clone(), *signal)),
        }
    }

    fn button_step(&self, target: &Target, note: Option<String>) -> Step {
        let learned = match target {
            Target::Existing(id) => self
                .buttons
                .devices
                .iter()
                .find(|d| d.id == *id)
                .map(|d| {
                    d.buttons
                        .iter()
                        .map(|b| b.label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty()),
            Target::New { .. } => None,
        };
        let mut words = match learned {
            Some(l) => format!("Learned so far: {l}."),
            None => "Name the button, then press it on the remote.".to_owned(),
        };
        if let Some(n) = note {
            words = format!("{n} {words}");
        }
        let radio = self.target_link(target).is_some_and(|(_, s)| s == Signal::Radio);
        let code = if radio {
            "If you have the button's Broadlink radio code (base64, beginning with sg), paste it here instead of pressing the button."
        } else {
            "If you have the button's Pronto code (beginning 0000) or its Broadlink code (base64, beginning with Jg), paste it here instead of pressing the button."
        };
        Step::form(
            "Which button?",
            Some(words),
            json!({
                "type": "object",
                "required": ["label"],
                "order": ["label", "code"],
                "properties": {
                    "label": {
                        "type": "string", "title": "The button", "minLength": 1, "maxLength": MAX_LABEL,
                        "description": "As it says on the remote, such as Power or Open"
                    },
                    "code": {
                        "type": "string", "title": "Or its code", "maxLength": MAX_CODE_TEXT,
                        "description": code
                    }
                }
            }),
        )
    }

    fn listening_step(&self, target: &Target, label: &str, radio: bool, found: Option<Option<u32>>) -> Step {
        let via = self.target_link(target).map(|(v, _)| v).unwrap_or_default();
        let what = self.named(&via);
        match (radio, found) {
            (false, _) => waiting(
                format!("Press {label} on the remote"),
                Some(format!(
                    "Point the remote at {what}, from a metre or so, and press the button once."
                )),
            ),
            (true, None) => waiting(
                format!("Hold {label} down on the remote"),
                Some(format!(
                    "Hold the remote near {what} and keep the button pressed while it looks for the remote's frequency, up to {} seconds.",
                    self.opts.device.learn.as_secs()
                )),
            ),
            (true, Some(khz)) => waiting(
                format!("Now press {label} once"),
                Some(format!(
                    "Found it{}. Let go of the button, then press it once, briefly.",
                    khz.map(|k| format!(" at {}", mhz(k))).unwrap_or_default()
                )),
            ),
        }
    }

    fn button_answer(&mut self, flow_id: &str, target: Target, input: &Map<String, Value>) -> Step {
        let label = text(input, "label");
        if label.is_empty() {
            return self.button_step(&target, None);
        }
        if label.chars().count() > MAX_LABEL {
            return self.button_step(
                &target,
                Some(format!("A button's name has up to {MAX_LABEL} characters.")),
            );
        }
        if let Target::Existing(id) = &target
            && let Some(d) = self.buttons.devices.iter().find(|d| d.id == *id)
            && d.buttons.iter().any(|b| b.label.eq_ignore_ascii_case(&label))
        {
            return self.button_step(
                &target,
                Some(format!(
                    "There is a button {label} already; give this one another name, or forget that one first."
                )),
            );
        }
        let Some((via, signal)) = self.target_link(&target) else {
            self.flows.remove(flow_id);
            return Step::error("The device is gone", Some("It was removed meanwhile.".into()));
        };
        let given = text(input, "code");
        if given.len() > MAX_CODE_TEXT {
            return self.button_step(
                &target,
                Some(format!("A code has at most {MAX_CODE_TEXT} characters.")),
            );
        }
        if !given.is_empty() {
            return self.given_code(flow_id, target, label, &given, signal);
        }
        let what = self.named(&via);
        let Some(h) = self.tasks.get(&via) else {
            return self.button_step(
                &target,
                Some(format!(
                    "{} was removed, so give the button's code instead.",
                    sentence(&what)
                )),
            );
        };
        match self.reach.get(&via) {
            Some(Reach::Online) => {}
            Some(Reach::Locked) => {
                return self.button_step(
                    &target,
                    Some(format!(
                        "{} is locked in the Broadlink app; unlock it there, or give the button's code.",
                        sentence(&what)
                    )),
                );
            }
            _ => {
                return self.button_step(
                    &target,
                    Some(format!(
                        "{} does not answer now; try again when it does, or give the button's code.",
                        sentence(&what)
                    )),
                );
            }
        }
        let radio = signal == Signal::Radio;
        if h.control
            .try_send(ToDevice::Learn {
                flow: flow_id.to_owned(),
                radio,
            })
            .is_err()
        {
            return self.button_step(&target, Some(format!("{} is busy; try again.", sentence(&what))));
        }
        if let Some(other) = self.listening.insert(via.clone(), flow_id.to_owned())
            && other != flow_id
        {
            self.reset_flow(&other);
            self.notifier.setup_updated(Self::ended(
                other,
                &format!("Another conversation took over {what}"),
                Some("Only one can learn with a Broadlink at a time.".into()),
            ));
        }
        let step = self.listening_step(&target, &label, radio, None);
        self.set_state(
            flow_id,
            FlowState::Listening {
                target,
                label,
                radio,
                found: false,
                khz: None,
            },
        );
        step
    }

    /// A conversation that was listening goes back to its question.
    pub(crate) fn reset_flow(&mut self, flow: &str) {
        if let Some(f) = self.flows.get_mut(flow)
            && let FlowState::Listening { target, .. } = &f.state
        {
            f.state = FlowState::Button {
                target: target.clone(),
            };
        }
    }

    /// How learning went, for the conversation that waits.
    pub(crate) fn learning(&mut self, flow_id: String, news: News) {
        let Some(FlowState::Listening {
            target,
            label,
            radio,
            khz,
            ..
        }) = self.flows.get(&flow_id).map(|f| f.state.clone())
        else {
            return;
        };
        let via = self.target_link(&target).map(|(v, _)| v).unwrap_or_default();
        let what = sentence(&self.named(&via));
        let step = match news {
            News::Listening => return,
            News::Found(k) => {
                self.set_state(
                    &flow_id,
                    FlowState::Listening {
                        target: target.clone(),
                        label: label.clone(),
                        radio,
                        found: true,
                        khz: k,
                    },
                );
                self.listening_step(&target, &label, radio, Some(k))
            }
            other => {
                if self.listening.get(&via) == Some(&flow_id) {
                    self.listening.remove(&via);
                }
                self.set_state(
                    &flow_id,
                    FlowState::Button {
                        target: target.clone(),
                    },
                );
                let wait = self.opts.device.learn.as_secs();
                match other {
                    News::Code(data) => {
                        let max = if radio { MAX_RADIO } else { MAX_RAW * 2 };
                        match bl::parse(&data, max) {
                            Ok(p) => self.take(&flow_id, target, label, p, khz, false),
                            Err(e) => Step::error(
                                "That cannot be kept",
                                Some(format!("The code learned cannot be used: {e}.")),
                            ),
                        }
                    }
                    News::Failed(e) => Step::error("Learning stopped", Some(format!("{what}: {e}."))),
                    News::TimedOut(Phase::Sweep) => Step::error(
                        "The remote's frequency was not found",
                        Some(format!(
                            "In {wait} seconds {} found no radio remote. Hold the button down near it all the time it looks, and try again. A remote that sends on neither 433 nor 315 MHz cannot be learned.",
                            self.named(&via)
                        )),
                    ),
                    News::TimedOut(Phase::Radio | Phase::Found) => Step::error(
                        "Nothing was heard",
                        Some(format!(
                            "The frequency was found, but in {wait} seconds no press came. Press the button once, briefly, near {}, and try again.",
                            self.named(&via)
                        )),
                    ),
                    News::TimedOut(Phase::Infrared) => Step::error(
                        "Nothing was heard",
                        Some(format!(
                            "In {wait} seconds {} heard no press. Point the remote at it, from closer, and try again.",
                            self.named(&via)
                        )),
                    ),
                    News::Listening | News::Found(_) => return,
                }
            }
        };
        self.notifier.setup_updated(SetupStep::new(flow_id, step));
    }

    /// A code given as text: Pronto for infrared, or Broadlink's own.
    fn given_code(
        &mut self,
        flow_id: &str,
        target: Target,
        label: String,
        given: &str,
        signal: Signal,
    ) -> Step {
        let pronto = given.split_whitespace().next() == Some("0000");
        if pronto {
            if signal == Signal::Radio {
                return self.button_step(
                    &target,
                    Some("A Pronto code is infrared; this remote sends by radio.".into()),
                );
            }
            return match codes::pronto(given) {
                Ok((frame, carrier)) => {
                    let code = codes::decode(&frame);
                    self.learn(flow_id, target, label, code, frame, carrier, None, true)
                }
                Err(e) => self.button_step(&target, Some(format!("The Pronto code cannot be used: {e}"))),
            };
        }
        let max = if signal == Signal::Radio {
            MAX_RADIO
        } else {
            MAX_RAW * 2
        };
        match bl::from_text(given, max) {
            Ok(p) => self.take(flow_id, target, label, p, None, true),
            Err(e) => self.button_step(&target, Some(format!("The code cannot be used: {e}."))),
        }
    }

    /// Keeps a Broadlink code, learned or given, in the hub's form.
    fn take(
        &mut self,
        flow_id: &str,
        target: Target,
        label: String,
        p: Packet,
        khz: Option<u32>,
        from_code: bool,
    ) -> Step {
        let signal = self.target_link(&target).map_or(Signal::Infrared, |(_, s)| s);
        let band = Band::of(p.kind);
        match (signal, band) {
            (Signal::Infrared, Some(Band::Infrared)) => {
                let press = bl::press(&p);
                let code = codes::decode_press(&press);
                let raw: Vec<u32> = match &code {
                    Some(c) => codes::frames(&press)
                        .into_iter()
                        .find(|f| codes::decode(f) == Some(*c))
                        .map(<[u32]>::to_vec)
                        .unwrap_or_default(),
                    None => press,
                };
                if code.is_none() && raw.len() < 7 {
                    return self.button_step(
                        &target,
                        Some("That was too short: only part of a press arrived. Press the button once more, a little longer, from closer.".into()),
                    );
                }
                if raw.len() > MAX_RAW {
                    return self.button_step(
                        &target,
                        Some("That was too long to keep. Press the button briefly.".into()),
                    );
                }
                self.learn(flow_id, target, label, code, raw, codes::CARRIER, None, from_code)
            }
            (Signal::Radio, Some(Band::Radio433 | Band::Radio315)) => {
                if p.timings.len() < 4 {
                    return self.button_step(&target, Some("That was too short to be a button.".into()));
                }
                let radio = Radio {
                    kind: p.kind,
                    repeat: p.repeat,
                    frequency_khz: khz,
                };
                self.learn(
                    flow_id,
                    target,
                    label,
                    None,
                    p.timings,
                    codes::CARRIER,
                    Some(radio),
                    from_code,
                )
            }
            (Signal::Infrared, _) => self.button_step(
                &target,
                Some("That is a radio code; this remote sends by infrared.".into()),
            ),
            (Signal::Radio, _) => self.button_step(
                &target,
                Some("That is an infrared code; this remote sends by radio.".into()),
            ),
        }
    }

    /// Keeps a learned button, adding the device when it is new.
    #[allow(clippy::too_many_arguments)]
    fn learn(
        &mut self,
        flow_id: &str,
        target: Target,
        label: String,
        code: Option<Code>,
        raw: Vec<u32>,
        carrier: u32,
        radio: Option<Radio>,
        from_code: bool,
    ) -> Step {
        let device = match target {
            Target::Existing(id) => id,
            Target::New {
                kind,
                name,
                via,
                signal,
            } => {
                if self.buttons.devices.len() >= MAX_DEVICES {
                    self.flows.remove(flow_id);
                    return Step::error(
                        "No more devices",
                        Some(format!(
                            "This module keeps at most {MAX_DEVICES} remote-controlled devices."
                        )),
                    );
                }
                let id = format!("rc_{}", homesm_base::ids::random(8));
                self.names.insert(id.clone(), name);
                self.buttons.devices.push(RcDevice {
                    id: id.clone(),
                    kind,
                    buttons: Vec::new(),
                    via,
                    signal,
                });
                id
            }
        };
        let Some(d) = self.buttons.devices.iter_mut().find(|d| d.id == device) else {
            self.flows.remove(flow_id);
            return Step::error("The device is gone", Some("It was removed meanwhile.".into()));
        };
        if d.buttons.len() >= MAX_BUTTONS {
            self.flows.remove(flow_id);
            return Step::error(
                "No more buttons",
                Some(format!("A device keeps at most {MAX_BUTTONS} buttons.")),
            );
        }
        let id = format!("b_{}", homesm_base::ids::random(6));
        d.buttons.push(Button {
            id: id.clone(),
            label: label.clone(),
            code,
            raw,
            carrier,
            radio,
        });
        let d = d.clone();
        self.save_buttons();
        self.announce_rc(&d);
        tracing::info!("learned {} {label} ({id})", d.id);
        self.set_state(
            flow_id,
            FlowState::Learned {
                device: d.id.clone(),
                button: id.clone(),
                from_code,
            },
        );
        self.learned_step(&d.id, &id, from_code, None)
    }

    fn learned_step(&self, device: &str, button: &str, from_code: bool, note: Option<&str>) -> Step {
        let d = self.buttons.devices.iter().find(|d| d.id == device);
        let Some((d, b)) = d.and_then(|d| d.buttons.iter().find(|b| b.id == button).map(|b| (d, b))) else {
            return Step::error("The button is gone", Some("It was forgotten meanwhile.".into()));
        };
        let mut words = what_words(b, from_code);
        if let Some(n) = note {
            words = format!("{n} {words}");
        }
        let hint = match d.signal {
            Signal::Infrared => format!(
                "Point {} at the device; it should do what the button does.",
                self.named(&d.via)
            ),
            Signal::Radio => "The device should do what the button does.".to_owned(),
        };
        Step::choice(
            format!("Learned {}", b.label),
            Some(words),
            vec![
                Choice::new("another", "Learn another button"),
                Choice::new("try", "Send it once to try").text(hint),
                Choice::new("done", "Done"),
            ],
        )
    }

    fn try_send(&mut self, device: &str, button: &str) -> String {
        let Some((d, b)) = self
            .buttons
            .devices
            .iter()
            .find(|d| d.id == device)
            .and_then(|d| {
                d.buttons
                    .iter()
                    .find(|b| b.id == button)
                    .map(|b| (d.clone(), b.clone()))
            })
        else {
            return "The button is gone.".into();
        };
        let Some(h) = self.tasks.get(&d.via) else {
            return "It cannot be sent: its Broadlink was removed.".into();
        };
        if self.reach.get(&d.via) != Some(&Reach::Online) {
            return format!("It cannot be sent: {} does not answer.", self.named(&d.via));
        }
        let job = Job {
            op: None,
            code: self.code_for(&d, &b, 1),
            deadline: None,
            what: b.label.clone(),
            sent: String::new(),
        };
        match h.jobs.try_send(job) {
            Ok(()) => "Sent once.".into(),
            Err(_) => "The Broadlink is busy; try again.".into(),
        }
    }

    fn forget_button(&mut self, device: &str, button: &str) -> Step {
        let Some(d) = self.buttons.devices.iter_mut().find(|d| d.id == device) else {
            return Step::error("The device is gone", None);
        };
        let Some(b) = d.buttons.iter().position(|b| b.id == button) else {
            return Step::error("The button is gone", None);
        };
        let label = d.buttons.remove(b).label;
        if d.buttons.is_empty() {
            let _ = self.remove(device);
            return Step::done(
                format!("Forgot {label}"),
                Some("It was the last button, so the device went too.".into()),
            );
        }
        let d = d.clone();
        self.save_buttons();
        self.announce_rc(&d);
        Step::done(format!("Forgot {label}"), None)
    }

    /// Follows remotes that answered at another address than they had.
    pub(crate) fn follow(&mut self, found: &[Found]) {
        let mut moved: BTreeMap<String, SocketAddr> = BTreeMap::new();
        for f in found {
            let mac = mac_text(&f.hello.mac);
            if let Some(r) = self.devices.remotes.iter_mut().find(|r| r.mac == mac)
                && r.host != f.host.to_string()
            {
                tracing::info!("{} moved from {} to {}", r.id, r.host, f.host);
                r.host = f.host.to_string();
                moved.insert(r.id.clone(), f.host);
            }
        }
        if moved.is_empty() {
            return;
        }
        self.save_devices();
        for (id, host) in moved {
            if let Some(h) = self.tasks.get(&id) {
                let _ = h.control.try_send(ToDevice::Target(host));
            }
        }
    }
}

/// An address typed in: an IP address or a host name, with `:port` when
/// it is not the module's.
async fn resolve(address: &str, port: u16) -> Option<SocketAddr> {
    if let Ok(a) = address.parse::<SocketAddr>() {
        return Some(a);
    }
    if let Ok(ip) = address.parse::<std::net::IpAddr>() {
        return Some(SocketAddr::new(ip, port));
    }
    let with_port = if address.contains(':') {
        address.to_owned()
    } else {
        format!("{address}:{port}")
    };
    tokio::net::lookup_host(with_port)
        .await
        .ok()?
        .find(SocketAddr::is_ipv4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(mhz(433_920), "433.92 MHz");
        assert_eq!(mhz(315_000), "315 MHz");
        assert_eq!(mhz(433_900), "433.9 MHz");
        let r = Radio {
            kind: 0xb2,
            repeat: 0,
            frequency_khz: None,
        };
        assert_eq!(radio_words(&r), "433 MHz radio");
        let b = Button {
            id: "b_1".into(),
            label: "Open".into(),
            code: None,
            raw: vec![1; 40],
            carrier: 38_000,
            radio: Some(Radio {
                frequency_khz: Some(433_920),
                ..r
            }),
        };
        assert_eq!(
            what_words(&b, false),
            "It is a 433.92 MHz radio code of 40 timings; it is sent as it was learned."
        );
        assert!(
            locked_text("the RM4 pro", "192.168.1.40").starts_with("The RM4 pro at 192.168.1.40 refuses")
        );
    }
}
